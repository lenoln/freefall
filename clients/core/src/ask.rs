//! Questions a client without its own window hands to the program that
//! started it (`--ask-parent`): Freefall PT on Windows shows them on screen.
//!
//! One JSON line on stdout asks, one line on stdin answers:
//!
//! ```text
//! ask: {"id":"8f..","kind":"confirm","text":"press #2 (button \"Delete\")","seconds":45}
//! 8f.. yes
//! ask-closed: 8f..
//! ```
//!
//! Only `ID yes` for the question on screen is a yes. No answer in time, a
//! closed stdin, another id or any other text never approves anything.

use std::cell::RefCell;
use std::io::BufRead;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::time::{Duration, Instant};

use serde::Serialize;

/// How long the consent question waits for the user.
pub const CONSENT_WAIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Question {
    pub id: String,
    /// `drive` (the real mouse and keyboard, for this run), `consent` (who
    /// receives the screen) or `confirm` (one risky action).
    pub kind: &'static str,
    /// drive: where. consent: the recipients. confirm: the action, in the brain's words.
    pub text: String,
    pub seconds: u64,
}

/// Shows confirmations to the user. The session polls it, so frames, stops
/// and Esc twice go on while the question is open.
pub trait Confirmer {
    fn ask(&mut self, q: &Question);
    /// The answer to the question with this id, once there is one.
    fn poll(&mut self, id: &str) -> Option<bool>;
    /// The question is over (answered, timed out or withdrawn).
    fn close(&mut self, id: &str);
}

/// The program that started this client, over stdin and stdout.
pub struct Parent {
    answers: Receiver<String>,
    out: Box<dyn FnMut(String)>,
}

/// One [`Parent`] for the consent step and the session.
pub type SharedParent = Rc<RefCell<Parent>>;

impl Parent {
    pub fn new(answers: Receiver<String>, out: Box<dyn FnMut(String)>) -> Self {
        Parent { answers, out }
    }

    /// Answers from stdin, questions on stdout.
    pub fn stdio() -> SharedParent {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Rc::new(RefCell::new(Parent::new(rx, Box::new(|line| println!("{line}")))))
    }

    /// Ask and wait: the consent step, before anything is captured.
    pub fn wait(&mut self, q: &Question) -> bool {
        self.ask(q);
        let deadline = Instant::now() + Duration::from_secs(q.seconds);
        let yes = loop {
            match self
                .answers
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(line) => {
                    if let Some(yes) = answer(&line, &q.id) {
                        break yes;
                    }
                }
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break false,
            }
        };
        self.close(&q.id);
        yes
    }
}

/// `ID yes` or `ID no` for this id; None for anything else.
fn answer(line: &str, id: &str) -> Option<bool> {
    match line.trim().split_once(' ') {
        Some((got, "yes")) if got == id => Some(true),
        Some((got, "no")) if got == id => Some(false),
        _ => None,
    }
}

impl Confirmer for Parent {
    fn ask(&mut self, q: &Question) {
        // Whatever came before the question cannot answer it.
        while self.answers.try_recv().is_ok() {}
        let json = serde_json::to_string(q).expect("a question serializes");
        (self.out)(format!("ask: {json}"));
    }

    fn poll(&mut self, id: &str) -> Option<bool> {
        loop {
            match self.answers.try_recv() {
                Ok(line) => {
                    if let Some(yes) = answer(&line, id) {
                        return Some(yes);
                    }
                }
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return Some(false),
            }
        }
    }

    fn close(&mut self, id: &str) {
        (self.out)(format!("ask-closed: {id}"));
    }
}

impl Confirmer for SharedParent {
    fn ask(&mut self, q: &Question) {
        self.borrow_mut().ask(q);
    }
    fn poll(&mut self, id: &str) -> Option<bool> {
        self.borrow_mut().poll(id)
    }
    fn close(&mut self, id: &str) {
        self.borrow_mut().close(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(seconds: u64) -> Question {
        Question {
            id: "k1".into(),
            kind: "confirm",
            text: "press #2 (button \"Delete\")\nsecond line".into(),
            seconds,
        }
    }

    #[test]
    fn only_a_yes_for_this_question_approves() {
        assert_eq!(answer("k1 yes\r", "k1"), Some(true));
        assert_eq!(answer("k1 no", "k1"), Some(false));
        for other in [
            "\u{feff}",
            "\u{feff}k1 yes",
            "yes",
            "k2 yes",
            "k1 YES",
            "k1  yes",
            "k1 yes please",
            "",
            "k1",
        ] {
            assert_eq!(answer(other, "k1"), None, "{other:?}");
        }
    }

    #[test]
    fn an_early_answer_a_closed_pipe_and_silence_are_not_a_yes() {
        let (tx, rx) = channel();
        let out = Rc::new(RefCell::new(Vec::new()));
        let log = out.clone();
        let mut p = Parent::new(rx, Box::new(move |l| log.borrow_mut().push(l)));
        tx.send("k1 yes".to_string()).unwrap();
        p.ask(&question(45));
        assert_eq!(p.poll("k1"), None, "sent before the question");
        assert!(!p.wait(&question(0)), "no time left");
        tx.send("k1 yes".to_string()).unwrap();
        assert_eq!(p.poll("k1"), Some(true));
        drop(tx);
        assert_eq!(p.poll("k1"), Some(false), "nobody is there");
        assert!(!p.wait(&question(45)));
        let lines = out.borrow();
        assert_eq!(lines[0].lines().count(), 1, "one line per question: {lines:?}");
        assert!(lines.contains(&"ask-closed: k1".to_string()));
    }
}
