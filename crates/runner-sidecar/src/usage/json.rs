//! Read selected paths from a JSON value streamed in byte slices.

use runner_protocol::turns::Agent;

use super::fields::{Path, Scope, Value};
use super::json_lex::{DeepValue, Scan, Token};

const MAX_DEPTH: usize = 64;
const USAGE_CAP: usize = 16_384;
const STRING_CAP: usize = 256;
/// Eight ASCII characters could each use a six-byte escape, plus the quotes.
const KEY_CAP: usize = 50;

/// A JSON reader that retains bounded captures and a stack of container kinds.
pub(super) struct JsonReader {
    agent: Agent,
    containers: [Container; MAX_DEPTH],
    depth: usize,
    deep_value: Option<DeepValue>,
    position: Position,
    token: Option<Token>,
    key: Vec<u8>,
    capture: Option<Capture>,
    selected: Value,
    invalid: bool,
}

#[derive(Clone, Copy)]
enum Container {
    Object(Option<Scope>),
    Array,
}

#[derive(Clone, Copy)]
enum Position {
    KeyOrClose,
    Key,
    Colon(Path),
    ValueOrClose,
    Value(Path),
    AfterValue,
}

struct Capture {
    path: Path,
    depth: usize,
    cap: usize,
    bytes: Vec<u8>,
}

impl JsonReader {
    /// Start reading one JSON value.
    pub(super) fn new(agent: Agent) -> Self {
        Self {
            agent,
            containers: [Container::Array; MAX_DEPTH],
            depth: 0,
            deep_value: None,
            position: Position::Value(Path::Object(Scope::Root)),
            token: None,
            key: Vec::new(),
            capture: None,
            selected: Value::default(),
            invalid: false,
        }
    }

    /// Consume another slice without retaining any skipped values.
    pub(super) fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.invalid {
                break;
            }
            if let Some(capture) = &mut self.capture {
                if capture.bytes.len() == capture.cap {
                    self.selected.over_limit = true;
                    self.end_partial_capture();
                } else {
                    capture.bytes.push(byte);
                }
            }
            self.invalid = !self.read_byte(byte);
        }
    }

    /// Return complete captures and delimited counts from any cut usage object.
    pub(super) fn finish(mut self) -> Value {
        self.selected.valid = !self.invalid
            && self.depth == 0
            && matches!(self.position, Position::AfterValue)
            && self.token.as_ref().is_none_or(Token::complete_at_end);
        self.end_partial_capture();
        self.selected
    }

    fn read_byte(&mut self, byte: u8) -> bool {
        if let Some(value) = &mut self.deep_value {
            let scan = value.scan(byte);
            if matches!(scan, Scan::End) {
                self.deep_value = None;
            }
            return !matches!(scan, Scan::Invalid);
        }
        if let Some(token) = &mut self.token {
            let scan = token.scan(byte);
            self.push_key(byte);
            match scan {
                Scan::More => return true,
                Scan::Invalid => return false,
                Scan::End => {
                    self.token = None;
                    self.end_token();
                    return true;
                }
                Scan::Delimiter => self.token = None,
            }
        }
        if matches!(byte, b' ' | b'\n' | b'\r' | b'\t') {
            return true;
        }
        match (self.position, byte) {
            (Position::KeyOrClose, b'}') | (Position::ValueOrClose, b']') => self.close(),
            (Position::KeyOrClose | Position::Key, b'"') => self.start_key(),
            (Position::Colon(path), b':') => self.position = Position::Value(path),
            (Position::Value(path), _) => return self.start_value(path, byte),
            (Position::ValueOrClose, _) => return self.start_value(Path::Skip, byte),
            (Position::AfterValue, _) => return self.after_value(byte),
            _ => return false,
        }
        true
    }

    fn start_key(&mut self) {
        if matches!(self.current_container(), Some(Container::Object(Some(_)))) {
            self.key.push(b'"');
        }
        self.token = Some(Token::string());
    }

    fn push_key(&mut self, byte: u8) {
        if self.key.len() == KEY_CAP {
            self.key.clear();
        } else if !self.key.is_empty() {
            self.key.push(byte);
        }
    }

    fn end_token(&mut self) {
        if matches!(self.position, Position::Key | Position::KeyOrClose) {
            let path = match self.current_container() {
                Some(Container::Object(Some(scope))) if !self.key.is_empty() => {
                    scope.key(&self.key)
                }
                _ => Path::Skip,
            };
            self.key.clear();
            self.position = Position::Colon(path);
        } else {
            self.end_capture();
        }
    }

    fn start_value(&mut self, path: Path, byte: u8) -> bool {
        self.start_capture(path, byte);
        self.position = Position::AfterValue;
        match byte {
            b'{' => {
                let scope = match path {
                    Path::Object(scope) => Some(scope),
                    _ => None,
                };
                self.open(Container::Object(scope), Position::KeyOrClose);
            }
            b'[' => self.open(Container::Array, Position::ValueOrClose),
            _ => {
                self.token = Token::start(byte);
                return self.token.is_some();
            }
        }
        true
    }

    fn after_value(&mut self, byte: u8) -> bool {
        match (self.current_container(), byte) {
            (Some(Container::Object(_)), b'}') | (Some(Container::Array), b']') => self.close(),
            (Some(Container::Object(_)), b',') => self.position = Position::Key,
            (Some(Container::Array), b',') => self.position = Position::Value(Path::Skip),
            _ => return false,
        }
        true
    }

    fn close(&mut self) {
        self.depth -= 1;
        self.position = Position::AfterValue;
        self.end_capture();
    }

    fn current_container(&self) -> Option<Container> {
        self.containers[..self.depth].last().copied()
    }

    fn open(&mut self, container: Container, position: Position) {
        if let Some(slot) = self.containers.get_mut(self.depth) {
            *slot = container;
            self.depth += 1;
            self.position = position;
        } else {
            self.selected.over_limit = true;
            self.capture = None;
            self.deep_value = Some(DeepValue::new());
        }
    }

    fn start_capture(&mut self, path: Path, byte: u8) {
        let cap = match (path, byte) {
            (Path::Event | Path::Model(_), b'"') => STRING_CAP,
            (Path::Usage(_), b'{') => USAGE_CAP,
            (Path::Usage(scope), other) if other != b'n' => {
                self.selected.bad_usage(scope);
                return;
            }
            _ => return,
        };
        self.capture = Some(Capture {
            path,
            depth: self.depth,
            cap,
            bytes: vec![byte],
        });
    }

    fn end_capture(&mut self) {
        if self
            .capture
            .as_ref()
            .is_some_and(|capture| capture.depth == self.depth)
            && let Some(capture) = self.capture.take()
        {
            self.selected
                .capture(capture.path, &capture.bytes, self.agent);
        }
    }

    fn end_partial_capture(&mut self) {
        if let Some(capture) = self.capture.take()
            && matches!(capture.path, Path::Usage(_))
        {
            self.selected
                .capture(capture.path, &capture.bytes, self.agent);
        }
    }
}

#[cfg(test)]
#[path = "_tests_/json_tests.rs"]
mod json_tests;
