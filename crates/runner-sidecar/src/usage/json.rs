//! Read selected paths from a JSON value streamed in byte slices.

use runner_protocol::turns::Agent;

use super::fields::{Format, OutputItem, Path, PayloadScope, Scope, Value};
use super::json_capture::Capture;
use super::json_lex::{DeepValue, Scan, Token};
use super::provider::UsageObjects;

const MAX_DEPTH: usize = 64;
/// The longest selected key can use six-byte escapes, plus the quotes.
const KEY_CAP: usize = 6 * "service_tier".len() + 2;

/// A JSON reader that retains bounded captures and a stack of container kinds.
pub(super) struct JsonReader {
    agent: Agent,
    format: Format,
    containers: [Container; MAX_DEPTH],
    depth: usize,
    deep_value: Option<DeepValue>,
    position: Position,
    token: Option<Token>,
    key: Vec<u8>,
    capture: Option<Capture>,
    selected: Value,
    item: OutputItem,
    usage_objects: UsageObjects,
    invalid: bool,
}

#[derive(Clone, Copy)]
enum Container {
    Object(Option<Scope>),
    Array(Path),
}

#[derive(Clone, Copy)]
enum Position {
    KeyOrClose,
    Key,
    Colon(Path),
    ValueOrClose(Path),
    Value(Path),
    AfterValue,
}

impl JsonReader {
    /// Start reading one JSON value.
    pub(super) fn new(agent: Agent, format: Format) -> Self {
        Self {
            agent,
            format,
            containers: [Container::Array(Path::Skip); MAX_DEPTH],
            depth: 0,
            deep_value: None,
            position: Position::Value(Path::Object(Scope::Payload(PayloadScope::Root))),
            token: None,
            key: Vec::new(),
            capture: None,
            selected: Value::default(),
            item: OutputItem::default(),
            usage_objects: UsageObjects::default(),
            invalid: false,
        }
    }

    /// Consume another slice without retaining any skipped values.
    pub(super) fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.invalid {
                break;
            }
            if let Some(capture) = &mut self.capture
                && !capture.push(byte)
            {
                self.selected.over_limit = true;
                self.end_partial_capture();
            }
            self.invalid = !self.read_byte(byte);
        }
    }

    /// Return complete captures and delimited counts from any cut usage object.
    pub(super) fn finish(mut self) -> (Value, UsageObjects) {
        self.selected.valid = !self.invalid
            && self.depth == 0
            && matches!(self.position, Position::AfterValue)
            && self.token.as_ref().is_none_or(Token::complete_at_end);
        self.end_partial_capture();
        (self.selected, self.usage_objects)
    }

    /// Finish one event and reset the reader while keeping the merged usage objects.
    pub(super) fn end_event(&mut self) -> Value {
        let next = Self {
            usage_objects: std::mem::take(&mut self.usage_objects),
            ..Self::new(self.agent, self.format)
        };
        std::mem::replace(self, next).finish().0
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
            (Position::KeyOrClose, b'}') | (Position::ValueOrClose(_), b']') => self.close(),
            (Position::KeyOrClose | Position::Key, b'"') => self.start_key(),
            (Position::Colon(path), b':') => self.position = Position::Value(path),
            (Position::Value(path) | Position::ValueOrClose(path), _) => {
                return self.start_value(path, byte);
            }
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
                    scope.key(&self.key, self.agent, self.format)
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
        match path {
            Path::ItemType => self.item.is_web_search = false,
            Path::Object(Scope::Action) | Path::ActionType => self.item.is_search = false,
            Path::Object(Scope::Item) if self.format == Format::Event => {
                self.selected.web_searches = 0;
            }
            Path::Array(_) => self.selected.web_searches = 0,
            _ => {}
        }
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
            b'[' => {
                let element = match path {
                    Path::Array(scope) => Path::Object(scope),
                    _ => Path::Skip,
                };
                self.open(Container::Array(element), Position::ValueOrClose(element));
            }
            _ => {
                self.token = Token::start(byte);
                return self.token.is_some();
            }
        }
        true
    }

    fn after_value(&mut self, byte: u8) -> bool {
        match (self.current_container(), byte) {
            (Some(Container::Object(_)), b'}') | (Some(Container::Array(_)), b']') => self.close(),
            (Some(Container::Object(_)), b',') => self.position = Position::Key,
            (Some(Container::Array(path)), b',') => self.position = Position::Value(path),
            _ => return false,
        }
        true
    }

    fn close(&mut self) {
        if matches!(
            self.current_container(),
            Some(Container::Object(Some(Scope::Item)))
        ) {
            let item = std::mem::take(&mut self.item);
            if item.is_web_search && item.is_search {
                self.selected.web_searches = self.selected.web_searches.saturating_add(1);
            }
        }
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
        if let Some(capture) = Capture::start(path, self.depth, byte) {
            self.capture = Some(capture);
        } else if let Path::Usage(scope) | Path::ToolUsage(scope) = path
            && byte != b'n'
        {
            self.selected.bad_usage(scope);
        }
    }

    fn end_capture(&mut self) {
        if let Some(capture) = self.capture.take_if(|capture| capture.depth == self.depth) {
            if let Path::Usage(scope) = capture.path
                && (self.format == Format::Event || scope == PayloadScope::Root)
                && !self.usage_objects.usage.merge(&capture.bytes)
            {
                self.selected.bad_usage(scope);
            }
            if let Path::ToolUsage(scope) = capture.path
                && !self.usage_objects.tool_usage.merge(&capture.bytes)
            {
                self.selected.bad_usage(scope);
            }
            self.selected
                .capture(capture.path, &capture.bytes, self.agent, &mut self.item);
        }
    }

    fn end_partial_capture(&mut self) {
        if let Some(capture) = self.capture.take()
            && matches!(capture.path, Path::Usage(_))
        {
            self.selected
                .capture(capture.path, &capture.bytes, self.agent, &mut self.item);
        }
    }
}

#[cfg(test)]
#[path = "_tests_/json_tests.rs"]
mod json_tests;
