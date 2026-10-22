use crate::error::Failure;
use clack_host::prelude::{HostHandlers, HostInfo, SharedHandler};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub(crate) struct Host;

impl HostHandlers for Host {
    type Shared<'a> = Shared;
    type MainThread<'a> = ();
    type AudioProcessor<'a> = ();
}

#[derive(Default)]
pub(crate) struct Shared {
    callback_requested: AtomicBool,
    failure: AtomicU8,
}

impl Shared {
    pub(crate) fn take_callback_request(&self) -> bool {
        self.callback_requested.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn failure(&self) -> Option<Failure> {
        match self.failure.load(Ordering::Acquire) {
            1 => Some(Failure::StartRefused),
            2 => Some(Failure::ProcessFailed),
            3 => Some(Failure::InvalidOutput),
            _ => None,
        }
    }

    pub(crate) fn fail(&self, failure: Failure) {
        let code = match failure {
            Failure::StartRefused => 1,
            Failure::ProcessFailed => 2,
            Failure::InvalidOutput => 3,
        };
        self.failure.store(code, Ordering::Release);
    }
}

impl SharedHandler<'_> for Shared {
    fn request_restart(&self) {}

    fn request_process(&self) {}

    fn request_callback(&self) {
        self.callback_requested.store(true, Ordering::Release);
    }
}

pub(crate) fn info() -> HostInfo {
    HostInfo::new("mixer", "", "", env!("CARGO_PKG_VERSION"))
        .expect("the host info has no NUL bytes")
}
