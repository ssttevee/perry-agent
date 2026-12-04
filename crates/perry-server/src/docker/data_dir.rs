//! Workspace data on a host folder (WI-163, design v11 section 2).
//!
//! The server runs in a container and cannot see host paths. It makes and copies folders with a
//! short helper container (see [`super::HelperSpec`]). The helper runs a shell script. The
//! script keeps its state in marker files, so the decision "which place has the data?" survives
//! a crash and a restart of the server:
//!
//! - `<dir>/.perry-<id>.complete`: the folder `<dir>/<id>` is complete and is the place of the
//!   data. A folder without this file is never the place of the data.
//! - `<dir>/.perry-<id>.staging`: a copy in progress. It is never the place of the data. The
//!   script deletes it and copies again.
//! - `<dir>/.perry-<id>.verified`: the copy in the staging folder passed the check.
//! - `.perry-moved` in the old volume: the data moved to the folder that the file names. The old
//!   volume has only the data from before the move.

/// The name of the environment variable of `[docker] workspace_data_dir`.
pub const WORKSPACE_DATA_DIR_ENV: &str = "PERRY_DOCKER_WORKSPACE_DATA_DIR";

/// The helper could not copy the data, or the check of the copy failed. Nothing is committed.
pub(super) const EXIT_COPY_FAILED: i64 = 20;
/// The old volume says that the data moved to another place.
pub(super) const EXIT_MOVED_ELSEWHERE: i64 = 31;

/// Check a value of `workspace_data_dir`. Returns the path without a trailing `/`, or `None` for
/// an empty value (the setting is off).
pub fn normalize_data_dir(raw: &str) -> Result<Option<String>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    if !raw.starts_with('/') {
        return Err("workspace_data_dir must be an absolute path of the Docker host".to_owned());
    }
    if raw.contains([':', ',', '\0', '\n', '\r']) {
        return Err(
            "workspace_data_dir must not contain a colon, a comma or a control character"
                .to_owned(),
        );
    }
    let path = raw.trim_end_matches('/');
    if path.is_empty() {
        return Err("workspace_data_dir must not be the root folder".to_owned());
    }
    if path.split('/').any(|part| part == ".." || part == ".") {
        return Err("workspace_data_dir must not contain \".\" or \"..\" parts".to_owned());
    }
    Ok(Some(path.to_owned()))
}

/// A workspace ID is used in a path. Accept only letters, digits and `-`.
pub(super) fn valid_workspace_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !id.starts_with('-')
}

/// The script that makes the folder of a workspace, and moves the old volume into it when
/// needed. Mounts: the data folder at `/base`, the old volume at `/src` (only when
/// `PERRY_HAS_SRC=1`). Exit codes: 0 ready, 20 copy failed (nothing committed), 30 foreign
/// folder, 31 data moved elsewhere, other: an error.
pub(super) const PREPARE_SCRIPT: &str = r#"
set -eu
ID="$PERRY_WS_ID"
D="/base/$ID"
STAGE="/base/.perry-$ID.staging"
VERIFIED="/base/.perry-$ID.verified"
MARK="/base/.perry-$ID.complete"
SRC=/src
fail() {
  rm -rf "$STAGE" "$VERIFIED" /tmp/perry-m1 /tmp/perry-m2 /tmp/perry-h1 /tmp/perry-h2
  echo "perry: $1" >&2
  exit 20
}
# The old volume must say "moved" before the folder counts as complete. Then a later start with
# another setting cannot use the old volume by mistake.
mark_moved() {
  printf '%s\n' "$D" > "$SRC/.perry-moved"
}
if [ -d "$D" ] && [ -f "$MARK" ]; then
  # Repair the marker of the old volume if an earlier run could not write it.
  if [ "$PERRY_HAS_SRC" = 1 ] && [ ! -e "$SRC/.perry-moved" ]; then
    mark_moved || echo "perry: cannot write the moved marker" >&2
  fi
  echo "perry: the folder is ready"
  exit 0
fi
if [ -e "$D" ]; then
  if [ -f "$VERIFIED" ] && [ ! -e "$STAGE" ]; then
    if [ "$PERRY_HAS_SRC" = 1 ]; then
      mark_moved || { echo "perry: cannot write the moved marker" >&2; exit 1; }
    fi
    touch "$MARK"
    rm -f "$VERIFIED"
    echo "perry: finished an earlier move"
    exit 0
  fi
  if [ "$PERRY_HAS_SRC" = 0 ] && [ -d "$D" ] && [ -z "$(ls -A "$D")" ]; then
    touch "$MARK"
    echo "perry: use the empty folder"
    exit 0
  fi
  echo "perry: the folder $D exists and Perry did not make it" >&2
  exit 30
fi
if [ "$PERRY_HAS_SRC" = 0 ]; then
  mkdir "$D"
  touch "$MARK"
  echo "perry: made the folder"
  exit 0
fi
# A marker for this same folder comes from a run that stopped before it committed. The old
# volume is still the place of the data, so the copy can start again.
if [ -e "$SRC/.perry-moved" ] && [ "$(cat "$SRC/.perry-moved")" != "$D" ]; then
  echo "perry: the data of this workspace moved to $(cat "$SRC/.perry-moved")" >&2
  exit 31
fi
rm -rf "$STAGE" "$VERIFIED"
mkdir "$STAGE" || fail "cannot make the staging folder"
cp -a "$SRC/." "$STAGE/" || fail "the copy failed"
chown --reference="$SRC" "$STAGE" || fail "cannot set the owner of the folder"
chmod --reference="$SRC" "$STAGE" || fail "cannot set the mode of the folder"
# The check: the same entries, types, modes, owners, sizes, link counts and link targets, and the
# same hashes. Extended attributes and ACLs are copied by `cp -a` but not checked.
manifest() {
  ( cd "$1" &&
    find . ! -type d -printf '%p\t%y\t%m\t%U\t%G\t%s\t%n\t%l\0' > "$2.a" &&
    find . -type d -printf '%p\t%y\t%m\t%U\t%G\0' >> "$2.a" &&
    LC_ALL=C sort -z "$2.a" > "$2" &&
    rm -f "$2.a" )
}
manifest "$SRC" /tmp/perry-m1 || fail "cannot list the old data"
manifest "$STAGE" /tmp/perry-m2 || fail "cannot list the copy"
cmp -s /tmp/perry-m1 /tmp/perry-m2 || fail "the check failed: the lists of entries differ"
( cd "$SRC" && find . -type f -exec sha256sum {} + > /tmp/perry-h1 ) || fail "cannot hash the old data"
( cd "$STAGE" && find . -type f -exec sha256sum {} + > /tmp/perry-h2 ) || fail "cannot hash the copy"
LC_ALL=C sort -k2 /tmp/perry-h1 > /tmp/perry-h1.s || fail "cannot sort the hashes"
LC_ALL=C sort -k2 /tmp/perry-h2 > /tmp/perry-h2.s || fail "cannot sort the hashes"
cmp -s /tmp/perry-h1.s /tmp/perry-h2.s || fail "the check failed: the hashes differ"
# Write the marker of the old volume first. If a later step fails, take it back.
mark_moved || fail "cannot write the moved marker in the old volume"
unmark() { rm -f "$SRC/.perry-moved"; }
touch "$VERIFIED" || { unmark; fail "cannot write the marker of the check"; }
mv "$STAGE" "$D" || { unmark; fail "cannot move the copy into place"; }
touch "$MARK" || { echo "perry: cannot write the complete marker" >&2; exit 1; }
rm -f "$VERIFIED"
echo "perry: moved the data"
"#;

/// The script of the check at server start: make a folder, set a mode, read the mode back.
/// Mount: the data folder at `/base`.
pub(super) const PROBE_SCRIPT: &str = r#"
set -eu
P="/base/.perry-probe-$$"
trap 'rmdir "$P" 2>/dev/null || true' EXIT
mkdir "$P"
chmod 750 "$P"
test "$(stat -c %a "$P")" = 750
chown 12345:12345 "$P"
test "$(stat -c %u:%g "$P")" = 12345:12345
echo "perry: the folder keeps modes and owners"
"#;

/// The script of the check of an old volume when the setting is off: did the data move to a
/// folder? Mount: the volume at `/src`, read only. Exit 31 if yes.
pub(super) const CHECK_MOVED_SCRIPT: &str = r#"
set -eu
if [ -e /src/.perry-moved ]; then
  echo "perry: the data of this workspace moved to $(cat /src/.perry-moved)" >&2
  exit 31
fi
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_value_turns_the_setting_off() {
        assert_eq!(normalize_data_dir(""), Ok(None));
        assert_eq!(normalize_data_dir("  "), Ok(None));
    }

    #[test]
    fn a_good_path_loses_its_trailing_slash() {
        assert_eq!(
            normalize_data_dir("/srv/perry/workspaces/"),
            Ok(Some("/srv/perry/workspaces".to_owned()))
        );
    }

    #[test]
    fn bad_paths_are_refused() {
        for bad in [
            "relative/dir",
            "/",
            "///",
            "/srv/../etc",
            "/srv/./x",
            "/srv/a:b",
            "/srv/a,b",
            "/srv/a\nb",
        ] {
            assert!(normalize_data_dir(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_workspace_id_cannot_escape_the_folder() {
        assert!(valid_workspace_id("0192f3a4-5b6c-7d8e-9f01-234567890abc"));
        for bad in ["", "..", "a/b", "a b", "-x", "a:b", "a\0b"] {
            assert!(!valid_workspace_id(bad), "{bad:?}");
        }
    }
}
