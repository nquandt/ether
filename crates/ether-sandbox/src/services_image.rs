//! The image of the services VM: its name, and how a node gets it
//! (`ether::services` has the VM itself).

use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;

use tokio::process::Command;

/// Where CI pushes the image of the services VM.
pub const REPOSITORY: &str = "ghcr.io/nquandt/ether-services";

const ENGINE: &str = "28.5.2";

/// The files that the image is made of, by their path in the repository.
const FILES: &[(&str, &str)] = &[
    (
        "runner/package.json",
        include_str!("../../../runner/package.json"),
    ),
    (
        "runner/src/stream.ts",
        include_str!("../../../runner/src/stream.ts"),
    ),
    (
        "runner/src/gate.ts",
        include_str!("../../../runner/src/gate.ts"),
    ),
    (
        "runner/src/names.ts",
        include_str!("../../../runner/src/names.ts"),
    ),
    (
        "services/Dockerfile",
        include_str!("../../../services/Dockerfile"),
    ),
    (
        "services/package.json",
        include_str!("../../../services/package.json"),
    ),
    ("services/runc", include_str!("../../../services/runc")),
    (
        "services/src/broker.ts",
        include_str!("../../../services/src/broker.ts"),
    ),
    (
        "services/src/engine.ts",
        include_str!("../../../services/src/engine.ts"),
    ),
    (
        "services/src/link.ts",
        include_str!("../../../services/src/link.ts"),
    ),
    (
        "services/src/main.ts",
        include_str!("../../../services/src/main.ts"),
    ),
];

/// The full name of this program's services image: the tag is made of the
/// content, as for the sandbox image ([`crate::sandbox_image`]).
pub fn image() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        format!(
            "{REPOSITORY}:docker-{ENGINE}-r{}",
            crate::sandbox_image::content_id(FILES)
        )
    })
}

/// Gets the image into microsandbox if it is not there: pulled, or, for a
/// version that is not released, built with Docker.
pub async fn get_image(tmp: &Path, msb_home: Option<&Path>) -> Result<(), String> {
    let name = image();
    let msb = || crate::harness::msb_command(msb_home);
    let out = msb()
        .args(["image", "ls"])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .any(|w| w == name)
    {
        return Ok(());
    }
    ether_data::log::log_line(&format!("getting the services image {name}"));
    let ok = |s: std::io::Result<std::process::ExitStatus>| s.is_ok_and(|s| s.success());
    if ok(quiet(msb().args(["pull", name])).status().await) {
        return Ok(());
    }
    for (path, text) in FILES {
        let p = tmp.join(path);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(p, text.replace("\r\n", "\n")).map_err(|e| e.to_string())?;
    }
    let mut build = Command::new("docker");
    build
        .args(["build", "-q", "-t", name, "-f"])
        .arg(tmp.join("services/Dockerfile"))
        .arg(tmp);
    if !ok(quiet(&mut build).status().await) {
        return Err(format!(
            "the image {name} could not be pulled, and Docker could not build it here"
        ));
    }
    crate::harness::docker_to_msb(name, tmp, msb_home).await
}

fn quiet(c: &mut Command) -> &mut Command {
    c.stdin(Stdio::null()).stdout(Stdio::null())
}
