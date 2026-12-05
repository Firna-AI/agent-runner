//! Refusal diagnostics from the file login store.

use tracing::Level;

use crate::logins::{LoginId, LoginRefusal, LoginStore};
use crate::tracing_capture::{Capture, Fields};

use super::FileLoginStore;

#[tokio::test]
async fn file_login_store_logs_only_the_fixed_refusal_warning() {
    let capture = Capture::default();
    let _subscriber = capture.install();
    let store = FileLoginStore::new(Default::default(), Default::default(), Default::default());
    let result = store
        .login_refused(
            &LoginId::Model("fixture-file-login".to_owned()),
            LoginRefusal::Unauthorized,
        )
        .await;
    assert!(matches!(result, Ok(())));
    assert_eq!(
        capture.events().as_slice(),
        [(
            Level::WARN,
            Fields(vec![(
                "message".to_owned(),
                "A provider refused a login".to_owned()
            )])
        )]
    );
}
