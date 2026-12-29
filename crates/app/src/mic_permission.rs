//! Whether Mononym may use the microphone. macOS sends silence, not an
//! error, when it isn't allowed, so it has to be asked.

// Only macOS says which.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Allowed,
    /// The person hasn't been asked, or hasn't answered yet.
    NotAsked,
    Refused,
}

#[cfg(target_os = "macos")]
mod system {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};

    use super::Permission;

    pub fn permission() -> Permission {
        // SAFETY: AVMediaTypeAudio is a constant string from the system, and
        // it is one of the two types this call accepts.
        let status = unsafe {
            AVMediaTypeAudio.map(|audio| AVCaptureDevice::authorizationStatusForMediaType(audio))
        };
        match status {
            Some(AVAuthorizationStatus::NotDetermined) => Permission::NotAsked,
            Some(AVAuthorizationStatus::Denied | AVAuthorizationStatus::Restricted) => {
                Permission::Refused
            }
            _ => Permission::Allowed,
        }
    }

    /// Shows the system's question. `answered` runs on another thread.
    pub fn ask(answered: impl Fn(bool) + Send + 'static) {
        let block = RcBlock::new(move |allowed: Bool| answered(allowed.as_bool()));
        // SAFETY: as above, and the system copies the block to keep it.
        unsafe {
            if let Some(audio) = AVMediaTypeAudio {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &block);
            }
        }
    }

    pub fn open_settings() {
        let _ = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            .spawn();
    }
}

#[cfg(not(target_os = "macos"))]
mod system {
    use super::Permission;

    /// Elsewhere, opening the microphone says if it isn't allowed.
    pub fn permission() -> Permission {
        Permission::Allowed
    }

    pub fn ask(answered: impl Fn(bool) + Send + 'static) {
        answered(true);
    }

    pub fn open_settings() {
        #[cfg(windows)]
        let _ = std::process::Command::new("explorer")
            .arg("ms-settings:privacy-microphone")
            .spawn();
    }
}

pub use system::{ask, open_settings, permission};

/// Whether [`open_settings`] does anything here.
pub const HAS_SETTINGS: bool = cfg!(any(target_os = "macos", windows));
