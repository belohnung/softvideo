//! Freeze the per-user selection at discovery; every session keeps the same API and vtable

use openh264_sys2::{API, DynamicAPI, libloading::APILoader};
use std::{env, fs, io::ErrorKind, os::fd::AsRawFd, path::PathBuf, sync::LazyLock};

pub(super) enum Backend {
    Disabled,
    Unavailable,
    System { api: DynamicAPI, min_qp: i32 },
    Cisco(DynamicAPI),
}

pub(super) static BACKEND: LazyLock<Backend> = LazyLock::new(|| {
    let absolute = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let Some(data) =
        absolute("XDG_DATA_HOME").or_else(|| absolute("HOME").map(|p| p.join(".local/share")))
    else {
        return system();
    };
    let dir = data.join("softvideo/openh264");
    match fs::read(dir.join("state")).as_deref() {
        Err(e) if e.kind() == ErrorKind::NotFound => system(),
        Ok(b"system\n") => system(),
        Ok(b"cisco\n") => cisco(dir),
        _ => Backend::Disabled,
    }
});

fn system() -> Backend {
    // OpenH264 2.6 and 2.7 share SONAME 8 and identical public codec headers
    let Ok(loader) = (unsafe { APILoader::new("libopenh264.so.8") }) else {
        return Backend::Unavailable;
    };
    // Bindgen stores individual symbol failures; check before using its infallible wrappers
    let (Ok(version), Ok(_), Ok(_)) = (
        &loader.WelsGetCodecVersion,
        &loader.WelsCreateSVCEncoder,
        &loader.WelsDestroySVCEncoder,
    ) else {
        return Backend::Unavailable;
    };
    let version = unsafe { version() };
    let min_qp = match (version.uMajor, version.uMinor) {
        // 2.6 allocates one raw frame; use GOM_MAX_QP_MODE for high-detail single slices
        (2, 6) => 36,
        (2, 7) => super::MIN_QP,
        _ => return Backend::Unavailable,
    };
    Backend::System {
        api: DynamicAPI::Libloading(loader),
        min_qp,
    }
}

fn cisco(dir: PathBuf) -> Backend {
    let Ok(file) = fs::File::open(dir.join("libopenh264-2.7.0-linux64.8.so")) else {
        return Backend::Unavailable;
    };
    // Use the same inode for the crate's SHA-256 check and dlopen across installer renames
    let path = format!("/proc/self/fd/{}", file.as_raw_fd());
    let Ok(api) = DynamicAPI::from_blob_path(path) else {
        return Backend::Unavailable;
    };
    // The crate also accepts Cisco's 2.6 binaries
    let version = unsafe { api.WelsGetCodecVersion() };
    if (version.uMajor, version.uMinor, version.uRevision) != (2, 7, 0) {
        return Backend::Unavailable;
    }
    Backend::Cisco(api)
}
