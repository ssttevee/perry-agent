//! The JSON Schema files of the installed pi package (WI-057).
//!
//! The `pi_schemas` request reads files only. It starts no pi process. The runner finds the
//! package from the pi program: it resolves the program (and symbolic links) to a real path,
//! and then looks in the parent directories for `schemas/settings.schema.json`.

use std::path::{Path, PathBuf};

use perry_protocol::RequestId;
use perry_protocol::runner::RunnerToServer;
use serde_json::Value;

use super::OpError;

/// Largest schema file that the runner reads, in bytes.
const MAX_SCHEMA_BYTES: u64 = 4 * 1024 * 1024;
/// How many parent directories the search looks at.
const MAX_ANCESTORS: usize = 8;

const SETTINGS_SCHEMA: &str = "schemas/settings.schema.json";
const MODELS_SCHEMA: &str = "schemas/models.schema.json";

/// Find the real path of the pi program. A bare name is searched in `PATH`.
fn resolve_program(pi_bin: &Path) -> Option<PathBuf> {
    let candidate = if pi_bin.components().count() > 1 || pi_bin.is_absolute() {
        pi_bin.to_path_buf()
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|dir| dir.join(pi_bin))
            .find(|p| p.is_file())?
    };
    candidate.canonicalize().ok()
}

/// Find the directory of the pi package: the first parent of the program that has the
/// settings schema.
pub(crate) fn find_package_dir(pi_bin: &Path) -> Option<PathBuf> {
    let program = resolve_program(pi_bin)?;
    program
        .ancestors()
        .skip(1)
        .take(MAX_ANCESTORS)
        .find(|dir| dir.join(SETTINGS_SCHEMA).is_file())
        .map(Path::to_path_buf)
}

fn read_json(path: &Path) -> Result<Value, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
    if meta.len() > MAX_SCHEMA_BYTES {
        return Err(format!("{path:?} is larger than {MAX_SCHEMA_BYTES} bytes"));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {path:?}: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{path:?} is not valid JSON: {e}"))
}

/// The version from `package.json` of the package, or `unknown`.
fn package_version(dir: &Path) -> String {
    read_json(&dir.join("package.json"))
        .ok()
        .and_then(|v| v.get("version").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Read the schemas. This blocks: call it from `spawn_blocking`.
pub(crate) fn read(id: RequestId, pi_bin: &Path) -> Result<RunnerToServer, OpError> {
    let dir = find_package_dir(pi_bin).ok_or_else(|| {
        OpError::new(
            "pi_schemas_failed",
            format!("cannot find the pi package files for {pi_bin:?}"),
        )
    })?;
    let settings =
        read_json(&dir.join(SETTINGS_SCHEMA)).map_err(|e| OpError::new("pi_schemas_failed", e))?;
    // The models schema is optional. A broken file is also left out, with a log line.
    let models_path = dir.join(MODELS_SCHEMA);
    let models = if models_path.is_file() {
        match read_json(&models_path) {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the pi models schema");
                None
            }
        }
    } else {
        None
    };
    Ok(RunnerToServer::PiSchemasResult {
        id,
        pi_version: package_version(&dir),
        settings,
        models,
    })
}
