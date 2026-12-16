//! Reading the artifact bundle a Sentry build tool uploads: a zip with a `manifest.json` that says
//! which file is a bundle, which is a map, and the debug ID each belongs to.

use std::collections::HashMap;
use std::io::{Cursor, Read};

use serde::Deserialize;
use uuid::Uuid;
use zip::ZipArchive;

use super::map::Map;

/// The most files one bundle may list. Far past any real build, and low enough that the zip
/// directory cannot be used to allocate.
const MAX_FILES: usize = 20_000;
/// One map or one JavaScript bundle, uncompressed.
const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
/// Everything read out of one upload, uncompressed.
const MAX_UNPACKED_BYTES: usize = 512 * 1024 * 1024;
/// What checking one upload's maps may decode to in total. Counted apart from the above because a
/// small map can decode to a large one, and a bundle can hold thousands of those.
const MAX_DECODED_BYTES: usize = 2 * 1024 * 1024 * 1024;

/// A map and the bundle it belongs to, checked and compressed for storage.
#[derive(Debug)]
pub struct Artifact {
    pub debug_id: Uuid,
    pub map: Vec<u8>,
    pub minified: Option<Vec<u8>>,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    files: HashMap<String, File>,
}

#[derive(Deserialize)]
struct File {
    #[serde(rename = "type")]
    kind: Option<String>,
    url: Option<String>,
    #[serde(default)]
    headers: HashMap<String, String>,
}

impl File {
    fn debug_id(&self) -> Option<Uuid> {
        // Header names differ in case between tools.
        self.headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("debug-id"))
            .and_then(|(_, id)| Uuid::parse_str(id).ok())
    }
}

/// Reads every map in the bundle that carries a debug ID.
///
/// The error text is shown to whoever ran the build, so it names the file and what to do. Anything
/// wrong fails the whole upload: a build that reports success while some maps were skipped is
/// found out about weeks later, from a minified stack trace.
pub fn read(bundle: &[u8]) -> Result<Vec<Artifact>, String> {
    // The directory is loaded before its length can be asked for, so count its headers first.
    if memchr::memmem::find_iter(bundle, b"PK\x01\x02")
        .take(MAX_FILES + 1)
        .count()
        > MAX_FILES
    {
        return Err(format!("the bundle lists more than {MAX_FILES} files"));
    }

    let mut unpacked = 0;
    let mut zip = ZipArchive::new(Cursor::new(bundle)).map_err(|e| format!("not a bundle: {e}"))?;
    let manifest: Manifest =
        serde_json::from_slice(&unpack(&mut zip, "manifest.json", &mut unpacked)?)
            .map_err(|e| format!("unreadable manifest.json: {e}"))?;

    let of_kind = |kind: &'static str| {
        manifest
            .files
            .iter()
            .filter(move |(_, file)| file.kind.as_deref() == Some(kind))
    };
    let minified: HashMap<Uuid, &String> = of_kind("minified_source")
        .filter_map(|(path, file)| Some((file.debug_id()?, path)))
        .collect();

    if of_kind("source_map").next().is_none() {
        return Err(
            "the upload contains no source maps: turn them on in the bundler (`sourcemap: true`)"
                .into(),
        );
    }

    let mut decoded = 0;
    let mut artifacts = Vec::new();
    for (path, file) in of_kind("source_map") {
        let Some(debug_id) = file.debug_id() else {
            continue;
        };
        let name = file.url.as_deref().unwrap_or(path);

        let map = unpack(&mut zip, path, &mut unpacked)?;
        let js = match minified.get(&debug_id) {
            Some(path) => Some(unpack(&mut zip, path, &mut unpacked)?),
            None => None,
        };
        // Decoded here only to find out that it can be: ingest has nobody to tell.
        decoded += Map::decode(&map, js.as_deref())
            .map_err(|e| format!("{name}: {e}"))?
            .weight;
        if decoded > MAX_DECODED_BYTES {
            return Err("the bundle's maps are too large together: upload it in parts".into());
        }

        artifacts.push(Artifact {
            debug_id,
            map: compress(&map)?,
            minified: js.as_deref().map(compress).transpose()?,
        });
    }

    if artifacts.is_empty() {
        return Err(
            "no file carries a debug ID, which is how an error is matched to its map: run \
             `sentry-cli sourcemaps inject` on the build before uploading, or use a Sentry \
             bundler plugin"
                .into(),
        );
    }

    Ok(artifacts)
}

/// Undoes [`compress`] on something this module stored.
pub fn decompress(stored: &[u8]) -> std::io::Result<Vec<u8>> {
    zstd::decode_all(stored)
}

fn compress(bytes: &[u8]) -> Result<Vec<u8>, String> {
    zstd::encode_all(bytes, 3).map_err(|e| e.to_string())
}

/// One file's contents. The limits count what comes out of the decompressor, never the size the
/// zip claims.
fn unpack(
    zip: &mut ZipArchive<Cursor<&[u8]>>,
    path: &str,
    unpacked: &mut usize,
) -> Result<Vec<u8>, String> {
    let file = zip.by_name(path).map_err(|e| format!("{path}: {e}"))?;

    let mut out = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("{path}: {e}"))?;

    if out.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{path} is larger than {} MB",
            MAX_FILE_BYTES / 1024 / 1024
        ));
    }
    *unpacked += out.len();
    if *unpacked > MAX_UNPACKED_BYTES {
        return Err(format!(
            "the bundle unpacks to more than {} MB: upload it in parts",
            MAX_UNPACKED_BYTES / 1024 / 1024
        ));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "bundle_tests.rs"]
mod tests;
