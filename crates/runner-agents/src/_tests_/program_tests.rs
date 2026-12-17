//! Gateway and machine offers for the pin and for other versions.

use runner_core::protocol::credentials::LoginKind;

use super::{Versions, login_kinds};

#[test]
fn version_rule_limits_gateway_kinds_to_the_pin() {
    const PIN: &str = "2.1.318";
    let gateway = Some(vec![LoginKind::Token, LoginKind::ApiKey]);
    for (case, version, versions, expected) in [
        ("pin under Pin", PIN, Versions::Pin, gateway.clone()),
        ("pin under PinOrLater", PIN, Versions::PinOrLater, gateway),
        (
            "later patch under PinOrLater",
            "2.1.400",
            Versions::PinOrLater,
            Some(Vec::new()),
        ),
        (
            "pin with build metadata under PinOrLater",
            "2.1.318+local",
            Versions::PinOrLater,
            Some(Vec::new()),
        ),
        ("later patch under Pin", "2.1.400", Versions::Pin, None),
        ("earlier patch", "2.1.317", Versions::PinOrLater, None),
        (
            "pre-release of the pin",
            "2.1.318-beta.1",
            Versions::PinOrLater,
            None,
        ),
        (
            "invalid semantic version",
            "2.1",
            Versions::PinOrLater,
            None,
        ),
    ] {
        assert_eq!(login_kinds(version, PIN, versions), expected, "{case}");
    }
}
