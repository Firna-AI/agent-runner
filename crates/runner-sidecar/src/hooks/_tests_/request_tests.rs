//! The text form of a request ID.

use super::RequestId;

#[test]
fn request_id_displays_as_a_hyphenated_lower_case_uuid() {
    let id = RequestId::from_u128(0x0123_4567_89ab_cdef_fedc_ba98_7654_3210);
    assert_eq!(id.to_string(), "01234567-89ab-cdef-fedc-ba9876543210");
}
