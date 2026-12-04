//! Deliver provider refusal reports on the gateway task tracker.

use crate::logins::{LoginId, LoginRefusal};
use crate::warning::Warning;

use super::OAuth;

impl OAuth {
    pub(crate) fn report_refusal(&self, id: LoginId, refusal: LoginRefusal) {
        let store = self.store.clone();
        self.jobs.tracker.spawn(async move {
            if store.login_refused(&id, refusal).await.is_err() {
                Warning::LoginRefusalReportFailed.log();
            }
        });
    }
}
