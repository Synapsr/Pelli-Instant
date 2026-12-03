//! Whether this computer suits the advisor, said before its 3.4 GB download:
//! memory, what runs the model, and the time a photo should take. Once the
//! pack is prepared, the time measured here replaces the estimate.
//!
//! - **Mac** (Apple Silicon): Metal on the chip's GPU, which shares the
//!   computer's memory. The model takes about 4 GB while it works: 16 GB
//!   leave room for the rest, with 8 GB the computer slows down. The estimate
//!   scales what an M4 (10-core GPU) measures, about 8 s a photo (3 s to read
//!   the photo, 5 s to write), with the GPU's computing power for the reading
//!   and its memory bandwidth for the writing.
//! - **Windows**: Vulkan on the graphics card the helper finds
//!   (`pelli-advisor --devices`). A card with 6 GB holds the whole model (a
//!   few seconds a photo); a smaller one holds part of it; an integrated GPU
//!   shares the computer's memory; without any, the processor runs it (an M4's
//!   processor takes 16 s a photo, a usual PC two or three times as long).

use cull_advisor::{Device, DeviceKind};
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
    /// 8 to 16 GB of memory, and no graphics card that holds the model: the
    /// rest of the computer slows down.
    MemoryLow,
    /// Less than 8 GB.
    MemoryTooLow,
    /// A photo should take more than about 20 s.
    SlowChip,
    /// No usable GPU: the processor runs the model.
    NoGpu,
    /// A Mac with an Intel processor.
    IntelMac,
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
    /// What runs the model: "Apple M4 Pro", "NVIDIA GeForce RTX 4070", the
    /// processor's name; `None` when unknown.
    pub device: Option<String>,
    /// Seconds a photo, estimated from the hardware.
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

/// What runs the model on a PC, from the helper's devices: the graphics card
/// (the largest), an integrated GPU, else the processor; its name and the
/// seconds a photo should take.
fn pc_device(devices: &[Device], logical_cores: usize) -> (Option<String>, f32, bool) {
    let largest = |kind| devices.iter().filter(|d| d.kind == kind).max_by_key(|d| d.memory_total);
    if let Some(card) = largest(DeviceKind::Gpu) {
        // The model's layers, its context and the image: about 4.5 GB.
        let s = if card.memory_total >= 6 * GB { 4.0 } else { 10.0 };
        return (Some(card.description.clone()), s, true);
    }
    if let Some(igpu) = largest(DeviceKind::IntegratedGpu) {
        return (Some(igpu.description.clone()), 18.0, true);
    }
    let cpu = devices.iter().find(|d| d.kind == DeviceKind::Cpu).map(|d| d.description.clone());
    // 25 s on 16 logical cores, slower with fewer.
    let s = 25.0 * (16.0 / logical_cores.max(1) as f32).clamp(0.6, 3.0);
    (cpu, s.round(), false)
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

/// The verdict from what was found: the worst of the reasons.
fn verdict_of(reasons: &[(FitVerdict, FitReason)]) -> FitVerdict {
    if reasons.iter().any(|(v, _)| *v == FitVerdict::Unsupported) {
        FitVerdict::Unsupported
    } else if reasons.iter().any(|(v, _)| *v == FitVerdict::Slow) {
        FitVerdict::Slow
    } else {
        FitVerdict::Good
    }
}

/// What this computer can expect: `devices` from the helper (`None` when
/// this build has no helper, or none of its builds answered), `measured`
/// the seconds a photo measured here.
pub(crate) fn fit(devices: Option<&[Device]>, measured: Option<f32>) -> AdvisorFit {
    let memory = crate::system::total_memory_bytes();
    let mut found: Vec<(FitVerdict, FitReason)> = Vec::new();
    let (device, estimated, holds_model) = if cfg!(target_os = "macos") {
        if std::env::consts::ARCH != "aarch64" {
            found.push((FitVerdict::Unsupported, FitReason::IntelMac));
        }
        let chip = chip_name();
        let estimated = chip.as_deref().and_then(estimate_seconds);
        // The GPU shares the computer's memory.
        (chip, estimated, false)
    } else {
        match devices {
            Some(list) => {
                let (name, s, gpu) = pc_device(list, crate::system::cpu_cores());
                if !gpu {
                    found.push((FitVerdict::Slow, FitReason::NoGpu));
                }
                // A card of 6 GB or more holds the whole model: the
                // computer's memory is not used for it.
                let holds = list.iter().any(|d| d.kind == DeviceKind::Gpu && d.memory_total >= 6 * GB);
                (name, Some(s), holds)
            }
            None => (None, None, false),
        }
    };
    if devices.is_none() && !(cfg!(target_os = "macos") && std::env::consts::ARCH != "aarch64") {
        found.push((FitVerdict::Unsupported, FitReason::HelperMissing));
    }
    match memory {
        Some(m) if m < 7 * GB => found.push((FitVerdict::Unsupported, FitReason::MemoryTooLow)),
        Some(m) if m < 15 * GB && !holds_model => found.push((FitVerdict::Slow, FitReason::MemoryLow)),
        _ => {}
    }
    if measured.or(estimated).is_some_and(|s| s > SLOW_SECONDS) && !found.iter().any(|(_, r)| *r == FitReason::NoGpu) {
        found.push((FitVerdict::Slow, FitReason::SlowChip));
    }
    AdvisorFit {
        verdict: verdict_of(&found),
        reasons: found.iter().map(|(_, r)| *r).collect(),
        memory_bytes: memory,
        device,
        estimated_seconds: estimated,
        measured_seconds: measured,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(kind: DeviceKind, description: &str, gb: u64) -> Device {
        Device {
            name: description.into(),
            description: description.into(),
            kind,
            memory_total: gb * GB,
            memory_free: gb * GB,
        }
    }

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
    fn a_pc_is_judged_by_its_graphics_card() {
        let cpu = dev(DeviceKind::Cpu, "AMD Ryzen 7 7700X", 32);
        let rtx = dev(DeviceKind::Gpu, "NVIDIA GeForce RTX 4070", 12);
        let small = dev(DeviceKind::Gpu, "NVIDIA GeForce GTX 1650", 4);
        let iris = dev(DeviceKind::IntegratedGpu, "Intel(R) Iris(R) Xe Graphics", 8);
        assert_eq!(
            pc_device(&[cpu.clone(), iris.clone(), rtx.clone()], 16),
            (Some("NVIDIA GeForce RTX 4070".into()), 4.0, true)
        );
        assert_eq!(pc_device(&[cpu.clone(), small], 16).1, 10.0);
        assert_eq!(pc_device(&[cpu.clone(), iris], 8).0.as_deref(), Some("Intel(R) Iris(R) Xe Graphics"));
        let (name, s, gpu) = pc_device(&[cpu], 8);
        assert_eq!((name.as_deref(), gpu), (Some("AMD Ryzen 7 7700X"), false));
        assert_eq!(s, 50.0);
    }

    #[test]
    fn this_computer_has_a_verdict() {
        let devices = [dev(DeviceKind::Cpu, "CPU", 16)];
        let f = fit(Some(&devices), Some(30.0));
        assert!(
            f.reasons.iter().any(|r| matches!(r, FitReason::SlowChip | FitReason::NoGpu))
                || f.verdict == FitVerdict::Unsupported
        );
        let missing = fit(None, None);
        assert!(missing.reasons.contains(&FitReason::HelperMissing) || missing.reasons.contains(&FitReason::IntelMac));
        let json = serde_json::to_value(&missing).unwrap();
        assert!(json["verdict"].is_string() && json["reasons"].is_array() && json.get("device").is_some());
    }
}
