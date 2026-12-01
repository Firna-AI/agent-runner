//! Integration tests with local peers for the protocol transports.

mod common;

#[path = "_tests_/line_tests.rs"]
mod line_tests;
#[path = "_tests_/process_stdio_tests.rs"]
mod process_stdio_tests;
#[path = "_tests_/websocket_framing_tests.rs"]
mod websocket_framing_tests;
#[path = "_tests_/websocket_tests.rs"]
mod websocket_tests;
