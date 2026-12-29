//! The speech engine and its model: pinned downloads, checked against a
//! SHA-256 in this file, in a folder of their own in the data folder. The
//! node gets them only after an owner turned dictation on for it.

use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ether_os::Os;
use ether_speech::sherpa;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};

/// The releases of sherpa-onnx (Apache-2.0), which also has the models.
const RELEASES: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download";

/// One file to download.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Download {
    /// The tag and the file name of the release.
    pub path: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// The library of each OS and CPU that has one.
const LIBRARIES: &[(Os, &str, Download)] = &[
    (
        Os::Windows,
        "x86_64",
        Download {
            path: "v2.0.4/sherpa-onnx-v2.0.4-win-x64-shared-MT-Release-no-tts-lib.tar.bz2",
            size: 8_477_986,
            sha256: "cb82aa455d4058ab68b64ba0db79f35aabc407c93b679608116555ea1b6a18ae",
        },
    ),
    (
        Os::Windows,
        "aarch64",
        Download {
            path: "v2.0.4/sherpa-onnx-v2.0.4-win-arm64-shared-MT-Release-no-tts-lib.tar.bz2",
            size: 8_009_854,
            sha256: "e8a8f3968e0dc932a952adb926025eaad4c750f1c92505ff34f0c87af3a92133",
        },
    ),
    (
        Os::Linux,
        "x86_64",
        Download {
            path: "v2.0.4/sherpa-onnx-v2.0.4-linux-x64-shared-no-tts-lib.tar.bz2",
            size: 10_496_079,
            sha256: "dcf27991f0c4becbc631087df6bb7459ebd9a87cbf7d92d5fbd4c77a7ba61293",
        },
    ),
    (
        Os::Linux,
        "aarch64",
        Download {
            path: "v2.0.4/sherpa-onnx-v2.0.4-linux-aarch64-shared-cpu-lib.tar.bz2",
            size: 13_572_156,
            sha256: "1d2aa0aa974438cca101bb7cbf54995bf305ac0f6992d058f2b3fe29b5c2008c",
        },
    ),
    (
        Os::Macos,
        "aarch64",
        Download {
            path: "v2.0.4/sherpa-onnx-v2.0.4-osx-arm64-shared-no-tts-lib.tar.bz2",
            size: 9_360_453,
            sha256: "2862e2cbd00c5a94e1a939b48f56b9d15f3a7361535e63deb92937d1928539b5",
        },
    ),
    (
        Os::Macos,
        "x86_64",
        Download {
            path: "v2.0.4/sherpa-onnx-v2.0.4-osx-x64-shared-no-tts-lib.tar.bz2",
            size: 10_712_221,
            sha256: "103ce1db60b4e30a4b2c52a9c852f8fb3c3376ebe808eff69f6063cd2bc377a4",
        },
    ),
];

/// NVIDIA Parakeet TDT 0.6B v2 (English, CC-BY-4.0), 8-bit, as sherpa-onnx gives it.
const MODEL: Download = Download {
    path: "asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v2-int8.tar.bz2",
    size: 482_423_982,
    sha256: "32138e576b4f074155bb3c51f3a7c242c741948b5fce2c6e670cfbf43ccd4775",
};

/// Silero VAD (MIT): it hears whether somebody speaks.
const LISTENER: Download = Download {
    path: "asr-models/silero_vad.onnx",
    size: 643_854,
    sha256: "9e2449e1087496d8d4caba907f23e0bd3f78d91fa552479bb9c23ac09cbb1fd6",
};

/// The folder of this set of files. A new version gets a new name.
const SET: &str = "parakeet-tdt-0.6b-v2-int8-sherpa-2.0.4";

/// What this OS and CPU downloads; `None` if there is no engine for them.
pub fn downloads(os: Os, arch: &str) -> Option<[Download; 3]> {
    let (_, _, lib) = LIBRARIES.iter().find(|(o, a, _)| *o == os && *a == arch)?;
    Some([*lib, LISTENER, MODEL])
}

/// What this computer downloads; `None` if it cannot run the engine. See
/// [`crate::supported`].
pub fn here(container: bool) -> Option<[Download; 3]> {
    downloads(Os::current(), std::env::consts::ARCH).filter(|_| !container)
}

fn root(data: &Path) -> PathBuf {
    data.join("speech")
}

/// The folder with the library and the model.
pub fn folder(data: &Path) -> PathBuf {
    root(data).join(SET)
}

/// The files are all there. They come into the folder with one rename, after
/// each check.
pub fn installed(data: &Path) -> bool {
    sherpa::missing(&folder(data)).is_none()
}

/// Deletes the engine and the model.
pub fn remove(data: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(root(data)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Downloads and unpacks the engine. `done` counts the bytes that came.
pub async fn install(data: &Path, files: &[Download], done: &AtomicU64) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("ether/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let root = root(data);
    // What an install that stopped in the middle left, and older sets.
    remove(data).map_err(|e| format!("{}: {e}", root.display()))?;
    let new = root.join("new");
    std::fs::create_dir_all(&new).map_err(|e| format!("{}: {e}", new.display()))?;
    for f in files {
        let name = f.path.rsplit('/').next().unwrap_or(f.path);
        let at = root.join(name);
        download(&client, &format!("{RELEASES}/{}", f.path), f, &at, done).await?;
        let (from, into) = (at.clone(), new.clone());
        tokio::task::spawn_blocking(move || unpack(&from, &into))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("{name}: {e}"))?;
    }
    if let Some(f) = sherpa::missing(&new) {
        return Err(format!("the download has no {f}"));
    }
    std::fs::rename(&new, folder(data)).map_err(|e| e.to_string())
}

async fn download(
    client: &reqwest::Client,
    url: &str,
    f: &Download,
    at: &Path,
    done: &AtomicU64,
) -> Result<(), String> {
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("{url}: HTTP {}", resp.status().as_u16()));
    }
    let mut file = std::fs::File::create(at).map_err(|e| format!("{}: {e}", at.display()))?;
    let (mut hash, mut size) = (Sha256::new(), 0);
    let mut body = resp.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|e| format!("{url}: {e}"))?;
        size += chunk.len() as u64;
        if size > f.size {
            break;
        }
        hash.update(&chunk);
        file.write_all(&chunk)
            .map_err(|e| format!("{}: {e}", at.display()))?;
        done.fetch_add(chunk.len() as u64, Ordering::Relaxed);
    }
    let sha = hex(&hash.finalize());
    if size != f.size || sha != f.sha256 {
        return Err(format!("{url} is not the file that Ether expects"));
    }
    Ok(())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Takes the files that the engine needs out of an archive, by name, and
/// nothing else; a file that is no archive moves as it is. The download goes.
fn unpack(from: &Path, into: &Path) -> Result<(), String> {
    let text = |e: std::io::Error| e.to_string();
    if from.extension().is_none_or(|e| e != "bz2") {
        let name = from.file_name().ok_or("no file name")?;
        return std::fs::rename(from, into.join(name)).map_err(text);
    }
    let wanted: Vec<&str> = sherpa::libraries(Os::current())
        .iter()
        .chain(sherpa::MODEL)
        .copied()
        .collect();
    let file = BufReader::with_capacity(1 << 20, std::fs::File::open(from).map_err(text)?);
    let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(file));
    for entry in tar.entries().map_err(text)? {
        let mut entry = entry.map_err(text)?;
        let path = entry.path().map_err(text)?.into_owned();
        let name = path.file_name().and_then(|n| n.to_str());
        let Some(name) = wanted.iter().find(|w| Some(**w) == name) else {
            continue;
        };
        // A link has no bytes of its own.
        if !entry.header().entry_type().is_file() {
            return Err(format!("{name} is not a file"));
        }
        let mut out = std::fs::File::create(into.join(name)).map_err(text)?;
        std::io::copy(&mut entry, &mut out).map_err(text)?;
    }
    std::fs::remove_file(from).map_err(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_computer_that_ether_has_a_release_for_has_an_engine() {
        for os in [Os::Windows, Os::Linux, Os::Macos] {
            for arch in ["x86_64", "aarch64"] {
                let files = downloads(os, arch).unwrap();
                assert!(files.iter().all(|f| f.sha256.len() == 64 && f.size > 0));
                assert!(files[0].path.contains(sherpa::VERSION));
            }
        }
        assert_eq!(downloads(Os::Linux, "riscv64"), None);
    }

    fn archive(at: &Path, files: &[(&str, &str)]) {
        let out = std::fs::File::create(at).unwrap();
        let mut tar = tar::Builder::new(bzip2::write::BzEncoder::new(
            out,
            bzip2::Compression::fast(),
        ));
        for (name, text) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(text.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            tar.append_data(&mut h, name, text.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn only_the_files_of_the_engine_come_out_of_an_archive() {
        let tmp = tempfile::TempDir::new().unwrap();
        let (at, into) = (tmp.path().join("a.tar.bz2"), tmp.path().join("new"));
        std::fs::create_dir(&into).unwrap();
        archive(
            &at,
            &[
                ("m/tokens.txt", "one"),
                ("m/README.md", "no"),
                ("m/test_wavs/en.wav", "no"),
            ],
        );
        unpack(&at, &into).unwrap();
        let names: Vec<_> = std::fs::read_dir(&into)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["tokens.txt"]);
        assert!(!at.exists());
    }

    #[test]
    fn a_folder_with_a_file_missing_is_not_installed() {
        let tmp = tempfile::TempDir::new().unwrap();
        assert!(!installed(tmp.path()));
        std::fs::create_dir_all(folder(tmp.path())).unwrap();
        for f in sherpa::MODEL.iter().chain([&sherpa::LISTENER]) {
            std::fs::write(folder(tmp.path()).join(f), "x").unwrap();
        }
        assert!(!installed(tmp.path()));
        for f in sherpa::libraries(Os::current()) {
            std::fs::write(folder(tmp.path()).join(f), "x").unwrap();
        }
        assert!(installed(tmp.path()));
        remove(tmp.path()).unwrap();
        assert!(!installed(tmp.path()));
        remove(tmp.path()).unwrap();
    }

    /// A file of another content is refused, and one that is too long.
    #[tokio::test]
    async fn a_file_with_another_hash_is_refused() {
        let app = axum::Router::new().route("/f", axum::routing::get(|| async { "hello" }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/f", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await });
        let tmp = tempfile::TempDir::new().unwrap();
        let at = tmp.path().join("f");
        let good = Download {
            path: "t/f",
            size: 5,
            sha256: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        };
        let done = AtomicU64::new(0);
        let c = reqwest::Client::new();
        download(&c, &url, &good, &at, &done).await.unwrap();
        assert_eq!(done.load(Ordering::Relaxed), 5);
        for wrong in [
            Download { size: 4, ..good },
            Download { size: 6, ..good },
            Download {
                sha256: MODEL.sha256,
                ..good
            },
        ] {
            assert!(download(&c, &url, &wrong, &at, &done).await.is_err());
        }
    }
}
