use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Clone, Copy, Debug)]
pub(super) enum RenameFailure {
    NotLocated,
    NotAttached,
    UnreadableName,
    Panicked,
    MissingHelpers,
    AllocFailed,
}

impl RenameFailure {
    const fn reason(self) -> &'static str {
        match self {
            Self::NotLocated => "the upload request was not found in this Discord build",
            Self::NotAttached => "an upload request hook could not be attached",
            Self::UnreadableName => "the file name of an upload could not be read",
            Self::Panicked => "renaming an upload failed unexpectedly",
            Self::MissingHelpers => "the helpers to rewrite an upload request are missing",
            Self::AllocFailed => "memory for the new upload name could not be allocated",
        }
    }
}

static REPORTED: AtomicU32 = AtomicU32::new(0);

pub(super) fn report_rename_failure(failure: RenameFailure) {
    let bit = 1 << failure as u32;
    if REPORTED.fetch_or(bit, Ordering::AcqRel) & bit == 0 {
        log::warn!(
            "anonymiseFileNames: {}; uploads can carry their real names",
            failure.reason()
        );
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "tests_upload_slot_binary.rs"]
mod binary_tests;
