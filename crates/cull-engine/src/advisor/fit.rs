//! Whether this computer suits the advisor, said before its 3.4 GB download:
//! memory, processor, and the time a photo should take. Once the pack is
//! prepared, the time measured here replaces the estimate.
//!
//! The model takes about 4 GB of memory while it works (3.3 GB on the GPU of
//! a Mac, which shares the computer's memory). 16 GB leave room for the rest;
//! with 8 GB the computer slows down while it comments. The estimate scales
//! what an M4 (10-core GPU) measures, about 8 s a photo (3 s to read the
//! photo, 5 s to write), with the GPU's computing power for the reading and
//! its memory bandwidth for the writing.

use serde::Serialize;

/// Seconds an M4 takes to read a photo and its facts, and to write.
const M4_READ_S: f32 = 3.0;
const M4_WRITE_S: f32 = 5.0;
/// GPU of the M4: FP32 TFLOPS, memory bandwidth in GB/s.
const M4_GPU: (f32, f32) = (4.3, 120.0);
/// A photo taking longer than this is "slow".
const SLOW_SECONDS: f32 = 20.0;
const GB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FitVerdict {
    /// Comments come in seconds, the computer stays fluid.
    Good,
    /// It works, slowly or by slowing the rest of the computer.
    Slow,
    /// It cannot run here.
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FitReason {
    /// 8 to 16 GB of memory: the rest of the computer slows down.
    MemoryLow,
    /// Less than 8 GB.
    MemoryTooLow,
    /// A photo should take more than about 20 s.
    SlowChip,
    /// A Mac with an Intel processor.
    IntelMac,
    /// Windows and Linux: not available yet.
    NotYetOnThisSystem,
    /// This build of the app has no `pelli-advisor` helper.
    HelperMissing,
}

/// Contract `AdvisorFit`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvisorFit {
    pub verdict: FitVerdict,
    pub reasons: Vec<FitReason>,
    pub memory_bytes: Option<u64>,
    /// "Apple M4 Pro"; `None` when unknown.
    pub chip: Option<String>,
    /// Seconds a photo, estimated from the processor.
    pub estimated_seconds: Option<f32>,
    /// Seconds a photo, measured on this computer.
    pub measured_seconds: Option<f32>,
}

/// GPU computing power (FP32 TFLOPS) and memory bandwidth (GB/s) of an
/// Apple chip from its name ("Apple M2 Max"). A newer generation than those
/// listed counts as the newest listed.
fn apple_gpu(chip: &str) -> Option<(f32, f32)> {
    let rest = chip.strip_prefix("Apple M")?;
    let generation: u32 = rest.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()?;
    let tier = if rest.contains("Ultra") {
        3
    } else if rest.contains("Max") {
        2
    } else if rest.contains("Pro") {
        1
    } else {
        0
    };
    const TABLE: [[(f32, f32); 4]; 5] = [
        [(2.6, 68.0), (5.2, 200.0), (10.4, 400.0), (21.0, 800.0)], // M1
        [(3.6, 100.0), (6.8, 200.0), (13.6, 400.0), (27.0, 800.0)], // M2
        [(4.1, 100.0), (7.4, 150.0), (16.4, 400.0), (28.0, 800.0)], // M3
        [(4.3, 120.0), (9.2, 273.0), (18.4, 546.0), (36.0, 1092.0)], // M4
        [(5.5, 153.0), (11.0, 307.0), (22.0, 614.0), (44.0, 1228.0)], // M5
    ];
    let g = (generation.clamp(1, TABLE.len() as u32) - 1) as usize;
    Some(TABLE[g][tier])
}

/// Seconds a photo on this Apple chip, rounded to the second.
pub(crate) fn estimate_seconds(chip: &str) -> Option<f32> {
    let (tflops, bandwidth) = apple_gpu(chip)?;
    let s = 1.0 + M4_READ_S * (M4_GPU.0 / tflops) + M4_WRITE_S * (M4_GPU.1 / bandwidth);
    Some(s.round().max(2.0))
}

/// The processor's name ("Apple M4 Pro"), from `machdep.cpu.brand_string`.
#[cfg(target_os = "macos")]
fn chip_name() -> Option<String> {
    let name = c"machdep.cpu.brand_string";
    let mut len: usize = 0;
    // SAFETY: first call asks for the size, the second fills a buffer of it.
    unsafe {
        if libc::sysctlbyname(name.as_ptr(), std::ptr::null_mut(), &mut len, std::ptr::null_mut(), 0) != 0 || len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len];
        if libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) != 0 {
            return None;
        }
        let s = String::from_utf8_lossy(&buf[..len]).trim_end_matches('\0').trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

#[cfg(not(target_os = "macos"))]
fn chip_name() -> Option<String> {
    None
}

/// What this computer can expect, `helper` saying whether this build has
/// the `pelli-advisor` helper, `measured` the seconds a photo measured here.
pub(crate) fn fit(helper: bool, measured: Option<f32>) -> AdvisorFit {
    let memory = crate::system::total_memory_bytes();
    let chip = chip_name();
    let estimated = chip.as_deref().and_then(estimate_seconds);
    let mut reasons = Vec::new();
    let mut verdict = FitVerdict::Good;
    let mut worst = |v: FitVerdict, r: FitReason| {
        reasons.push(r);
        verdict = match (verdict, v) {
            (FitVerdict::Unsupported, _) | (_, FitVerdict::Unsupported) => FitVerdict::Unsupported,
            (FitVerdict::Slow, _) | (_, FitVerdict::Slow) => FitVerdict::Slow,
            _ => FitVerdict::Good,
        };
    };
    if cfg!(target_os = "macos") {
        if std::env::consts::ARCH != "aarch64" {
            worst(FitVerdict::Unsupported, FitReason::IntelMac);
        }
    } else if !helper {
        worst(FitVerdict::Unsupported, FitReason::NotYetOnThisSystem);
    }
    if cfg!(target_os = "macos") && !helper && std::env::consts::ARCH == "aarch64" {
        worst(FitVerdict::Unsupported, FitReason::HelperMissing);
    }
    match memory {
        Some(m) if m < 7 * GB => worst(FitVerdict::Unsupported, FitReason::MemoryTooLow),
        Some(m) if m < 15 * GB => worst(FitVerdict::Slow, FitReason::MemoryLow),
        _ => {}
    }
    if measured.or(estimated).is_some_and(|s| s > SLOW_SECONDS) {
        worst(FitVerdict::Slow, FitReason::SlowChip);
    }
    AdvisorFit {
        verdict,
        reasons,
        memory_bytes: memory,
        chip,
        estimated_seconds: estimated,
        measured_seconds: measured,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_follow_the_chip() {
        assert_eq!(estimate_seconds("Apple M4"), Some(9.0));
        let m1 = estimate_seconds("Apple M1").unwrap();
        let m1_max = estimate_seconds("Apple M1 Max").unwrap();
        assert!(m1 > 12.0 && m1_max < 5.0, "{m1} {m1_max}");
        // A generation newer than the table counts as the newest.
        assert_eq!(estimate_seconds("Apple M9 Pro"), estimate_seconds("Apple M5 Pro"));
        assert_eq!(estimate_seconds("Intel(R) Core(TM) i7"), None);
    }

    #[test]
    fn this_computer_has_a_verdict() {
        let f = fit(true, Some(30.0));
        assert!(f.reasons.contains(&FitReason::SlowChip) || f.verdict == FitVerdict::Unsupported);
        let json = serde_json::to_value(fit(false, None)).unwrap();
        assert!(json["verdict"].is_string() && json["reasons"].is_array());
    }
}
