//! Resource limits of a workspace container (WI-111, design v8 section 3).
//!
//! `[docker] cpus` and `[docker] memory` are the limits for all workspaces. A workspace can
//! have its own values. These functions check the values and turn them into the units of
//! the Docker `HostConfig`: `NanoCpus` and `Memory` (bytes).

/// Docker needs at least 6 MiB of memory for a container.
const MIN_MEMORY_BYTES: u64 = 6 * 1024 * 1024;
const NANO: f64 = 1_000_000_000.0;

/// The limits that go into the container spec. `None` means no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResourceLimits {
    /// CPUs in units of 10^-9 CPU (`HostConfig.NanoCpus`).
    pub nano_cpus: Option<i64>,
    /// Memory in bytes (`HostConfig.Memory`).
    pub memory_bytes: Option<i64>,
}

/// A limit value that is not valid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct LimitError(pub String);

/// Check a CPU count and convert it to `NanoCpus`. The value must be finite and greater than 0.
pub fn parse_cpus(cpus: f64) -> Result<i64, LimitError> {
    if !cpus.is_finite() || cpus <= 0.0 {
        return Err(LimitError("cpus must be a number greater than 0".into()));
    }
    let nano = (cpus * NANO).round();
    if !(1.0..=(i64::MAX as f64)).contains(&nano) || nano < 1_000_000.0 {
        // Docker needs at least 0.001 CPU.
        return Err(LimitError("cpus must be at least 0.001".into()));
    }
    Ok(nano as i64)
}

/// Parse a memory size such as `"12g"`, `"512m"`, `"2GiB"` or `"1073741824"` (bytes).
/// The units are binary (1k = 1024 bytes). The size must be at least 6 MiB.
pub fn parse_memory(text: &str) -> Result<i64, LimitError> {
    let bad = || {
        LimitError(format!(
            "memory must be a size such as \"12g\" or \"512m\", not \"{text}\""
        ))
    };
    let t = text.trim().to_ascii_lowercase();
    let digits_end = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (num, unit) = t.split_at(digits_end);
    let num: u64 = num.parse().map_err(|_| bad())?;
    let unit = unit.trim();
    let mult: u64 = match unit {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        "t" | "tb" | "tib" => 1 << 40,
        _ => return Err(bad()),
    };
    let bytes = num
        .checked_mul(mult)
        .filter(|b| *b <= i64::MAX as u64)
        .ok_or_else(|| LimitError("memory is too large".into()))?;
    if bytes < MIN_MEMORY_BYTES {
        return Err(LimitError("memory must be at least 6m".into()));
    }
    Ok(bytes as i64)
}

/// The limits of a workspace. A value of the workspace wins over the instance value. `None`
/// in both places means no limit.
pub fn resolve(
    config_cpus: Option<f64>,
    config_memory: Option<&str>,
    ws_cpus: Option<f64>,
    ws_memory: Option<&str>,
) -> Result<ResourceLimits, LimitError> {
    let cpus = ws_cpus.or(config_cpus).map(parse_cpus).transpose()?;
    let memory = ws_memory.or(config_memory).map(parse_memory).transpose()?;
    Ok(ResourceLimits {
        nano_cpus: cpus,
        memory_bytes: memory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpus_become_nano_cpus() {
        assert_eq!(parse_cpus(1.0).unwrap(), 1_000_000_000);
        assert_eq!(parse_cpus(3.5).unwrap(), 3_500_000_000);
        assert_eq!(parse_cpus(0.001).unwrap(), 1_000_000);
    }

    #[test]
    fn bad_cpus_are_refused() {
        for v in [0.0, -1.0, f64::NAN, f64::INFINITY, 0.0001] {
            assert!(parse_cpus(v).is_err(), "{v}");
        }
    }

    #[test]
    fn memory_units_are_binary() {
        assert_eq!(parse_memory("12g").unwrap(), 12 << 30);
        assert_eq!(parse_memory("512M").unwrap(), 512 << 20);
        assert_eq!(parse_memory(" 2GiB ").unwrap(), 2 << 30);
        assert_eq!(parse_memory("1073741824").unwrap(), 1 << 30);
        assert_eq!(parse_memory("8 g").unwrap(), 8 << 30);
    }

    #[test]
    fn bad_memory_is_refused() {
        for v in ["", "g", "12x", "-1g", "1.5g", "5m", "99999999999999t"] {
            assert!(parse_memory(v).is_err(), "{v}");
        }
    }

    #[test]
    fn a_workspace_value_wins_over_the_instance_value() {
        let l = resolve(Some(4.0), Some("8g"), Some(2.0), None).unwrap();
        assert_eq!(l.nano_cpus, Some(2_000_000_000));
        assert_eq!(l.memory_bytes, Some(8 << 30));
        assert_eq!(
            resolve(None, None, None, None).unwrap(),
            ResourceLimits::default()
        );
    }
}
