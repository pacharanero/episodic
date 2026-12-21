// SPDX-FileCopyrightText: 2026 Dr Marcus Baw and Koloki Ltd
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Builds the workbench frontend into `eps` when `gui/dist` holds a build of
//! it (G1). Cargo never runs Node: `npm --prefix gui run build` makes the
//! build, and the release workflows and the crates.io package carry it.
//! Without one, `eps gui` needs `--assets`.
//!
//! `EPS_REQUIRE_FRONTEND=1` makes a missing build an error rather than a
//! warning, so a release cannot ship without the workbench.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

const MISSING: &str = "there is no frontend build in gui/dist, so `eps gui` will need --assets; to build the workbench into eps, run `npm --prefix gui ci --ignore-scripts` and `npm --prefix gui run build` first";

fn main() {
    let root = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets the manifest directory"),
    );
    let dist = root.join("gui/dist");
    println!("cargo::rerun-if-env-changed=EPS_REQUIRE_FRONTEND");
    // Watch the build once it exists, and until then the folder it will
    // appear in, so a frontend built later is picked up.
    if dist.is_dir() {
        println!("cargo::rerun-if-changed=gui/dist");
    } else if root.join("gui").is_dir() {
        println!("cargo::rerun-if-changed=gui");
    } else {
        println!("cargo::rerun-if-changed=build.rs");
    }
    let required = match env::var("EPS_REQUIRE_FRONTEND").as_deref() {
        Err(_) | Ok("" | "0") => false,
        Ok("1") => true,
        Ok(other) => fail(&format!(
            "EPS_REQUIRE_FRONTEND must be 1 or 0, not {other:?}"
        )),
    };
    let files = frontend(&dist);
    if files.is_empty() {
        if required {
            fail(MISSING);
        }
        println!("cargo::warning={MISSING}");
    }
    let mut code = String::from("pub const FILES: &[(&str, &[u8])] = &[\n");
    for (name, path) in files {
        let Some(path) = path.to_str() else {
            fail(&format!("{} is not a UTF-8 path", path.display()));
        };
        code.push_str(&format!("    ({name:?}, include_bytes!({path:?})),\n"));
    }
    code.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets the output directory"));
    fs::write(out.join("frontend.rs"), code).expect("could not write the frontend table");
}

/// The page, the dependencies' licences and everything directly under
/// `assets/`, by the name the server looks them up by. The server decides
/// which of them it serves. Empty when there is no `index.html`.
fn frontend(dist: &Path) -> Vec<(String, PathBuf)> {
    if !dist.join("index.html").is_file() {
        return Vec::new();
    }
    let mut files = vec![("index.html".to_owned(), dist.join("index.html"))];
    if dist.join("licences.md").is_file() {
        files.push(("licences.md".to_owned(), dist.join("licences.md")));
    }
    if let Ok(entries) = fs::read_dir(dist.join("assets")) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if let (Ok(name), true) = (entry.file_name().into_string(), path.is_file()) {
                files.push((format!("assets/{name}"), path));
            }
        }
    }
    files.sort();
    files
}

fn fail(message: &str) -> ! {
    println!("cargo::error={message}");
    std::process::exit(1);
}
