// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

//! Hand a second launch to the active player in this channel, including file-manager URLs.

use super::{CHANNEL, video_url};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    time::Duration,
};

const LIMIT: u64 = 1024 * 1024;

pub fn inputs(args: impl Iterator<Item = OsString>) -> Vec<PathBuf> {
    args.filter_map(|arg| {
        if let Some(text) = arg.to_str() {
            if let Some(link) = video_url(text) {
                return Some(PathBuf::from(link));
            }
            if text.starts_with("file://") {
                return url::Url::parse(text).ok()?.to_file_path().ok();
            }
        }
        let path = PathBuf::from(arg);
        Some(std::path::absolute(&path).unwrap_or(path))
    })
    .collect()
}

#[derive(Default)]
pub struct Instance {
    listener: Option<UnixListener>,
    path: Option<PathBuf>,
    _lock: Option<File>,
}

impl Instance {
    pub fn start(separate: bool, files: &[PathBuf]) -> io::Result<Option<Self>> {
        if separate {
            return Ok(Some(Self::default()));
        }
        let dir = CHANNEL.runtime_dir()?;
        let path = dir.join("window.sock");
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("window.lock"))?;
        match lock.try_lock() {
            Ok(()) => (),
            Err(fs::TryLockError::WouldBlock) => {
                let bytes = serde_json::to_vec(files)?;
                if bytes.len() as u64 >= LIMIT {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                for _ in 0..20 {
                    if let Ok(mut stream) = UnixStream::connect(&path) {
                        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                        stream.write_all(&bytes)?;
                        return Ok(None);
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                return Err(io::ErrorKind::ConnectionRefused.into());
            }
            Err(fs::TryLockError::Error(err)) => return Err(err),
        }
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        Ok(Some(Self {
            listener: Some(listener),
            path: Some(path),
            _lock: Some(lock),
        }))
    }

    pub fn receive(&self, ctx: &egui::Context) -> Option<Vec<PathBuf>> {
        let listener = self.listener.as_ref()?;
        ctx.request_repaint_after(Duration::from_millis(200));
        let (client, _) = listener.accept().ok()?;
        client
            .set_read_timeout(Some(Duration::from_millis(40)))
            .ok()?;
        let mut bytes = Vec::new();
        client.take(LIMIT).read_to_end(&mut bytes).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if let Some(p) = &self.path {
            let _ = fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalize_before_sending_to_another_working_directory() {
        let files = inputs(
            [
                "movie.mkv",
                "file:///dir/a%20b.mkv",
                "https://youtu.be/abcdefghijk?t=42",
            ]
            .into_iter()
            .map(OsString::from),
        );
        assert!(files[0].is_absolute());
        assert_eq!(files[1], PathBuf::from("/dir/a b.mkv"));
        assert_eq!(
            files[2],
            PathBuf::from("https://www.youtube.com/watch?v=abcdefghijk")
        );
    }
}
