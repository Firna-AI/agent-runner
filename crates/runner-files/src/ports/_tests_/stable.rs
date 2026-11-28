//! Verify two-sample admission and removal for independent listening sockets.

use std::sync::{Arc, Mutex};

use runner_core::protocol::optional_reports::ListeningPort;
use unimock::{MockFn, Unimock, matching};

use super::{PortScannerMock, Ports, Socket};

#[test]
fn two_scans_stabilize_each_socket_without_collapsing_equal_ports() {
    let one = Socket {
        port: 8080,
        address: "127.0.0.1".parse().unwrap(),
        inode: 11,
    };
    let two = Socket {
        port: 8080,
        address: "::1".parse().unwrap(),
        inode: 22,
    };
    let listener = |name: &str| ListeningPort {
        port: 8080,
        name: Some(name.to_owned()),
        folder: None,
    };
    let left = (one, listener("left"));
    let right = (two, listener("right"));
    let scanner = Unimock::new((
        PortScannerMock::scan
            .next_call(matching!())
            .returns(Ok(vec![left.clone(), right.clone()])),
        PortScannerMock::scan
            .next_call(matching!())
            .returns(Ok(vec![left, right.clone()])),
        PortScannerMock::scan
            .next_call(matching!())
            .returns(Ok(vec![right.clone()])),
        PortScannerMock::scan
            .next_call(matching!())
            .returns(Ok(vec![right])),
    ));
    let ports = Ports {
        scanner: Arc::new(scanner),
        state: Mutex::default(),
    };
    let scan = || ports.observe(ports.scanner.scan().unwrap());
    let before = ports.current();
    scan();
    assert_eq!(ports.current(), before);
    scan();
    let both = vec![listener("left"), listener("right")];
    assert_eq!(ports.current(), both);
    scan();
    assert_eq!(ports.current(), both);
    scan();
    assert_eq!(ports.current(), vec![listener("right")]);
}
