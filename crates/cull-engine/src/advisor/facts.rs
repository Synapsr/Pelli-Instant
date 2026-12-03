//! The engine's measures of a photo, as short plain-language facts the
//! advisor builds on (`FACTS` in its prompt): the verdict and its reasons,
//! focus, motion blur, exposure, faces, similar shots, the aesthetic rank and
//! the camera settings when the file has them. In English whatever the app
//! language: the rules say how to use them, never to quote them.

use crate::pipeline::EYE_OPEN_THRESHOLD;
use crate::ProjectState;
use cull_types::{GroupKind, Reason, Verdict};

pub(crate) fn verdict_label(v: Verdict) -> &'static str {
    match v {
        Verdict::Keep => "Selected",
        Verdict::Maybe => "To review",
        Verdict::Reject => "Rejected",
    }
}

fn reason_text(r: Reason) -> &'static str {
    match r {
        Reason::Blurry => "the whole frame is out of focus",
        Reason::MotionBlur => "camera shake or motion blur",
        Reason::SubjectOutOfFocus => "the main subject's face is soft while the rest of the frame is sharp",
        Reason::EyesClosed => "eyes closed (main subject or most faces)",
        Reason::Underexposed => "too dark (crushed shadows)",
        Reason::Overexposed => "too bright (blown highlights)",
        Reason::Duplicate => "a better shot of the same moment exists in the set",
        Reason::ExactDuplicate => "near-identical copy of another photo",
        Reason::LowAesthetic => "low aesthetic score compared with the rest of the set",
    }
}

fn band(focus: f32) -> &'static str {
    if focus >= 0.9 {
        "sharp"
    } else if focus >= 0.6 {
        "slightly soft"
    } else if focus >= 0.3 {
        "soft"
    } else {
        "blurry"
    }
}

fn pct(v: f32) -> String {
    format!("{}%", (v * 100.0).round() as i64)
}

/// The facts of photo `id`, one per line (`- …`), and its verdict; `None`
/// while it is not analysed.
pub(crate) fn facts(st: &ProjectState, id: &str) -> Option<(String, Verdict)> {
    let a = st.assessments.get(id)?;
    let row = st.analyses.get(id)?;
    let metrics = row.metrics.as_ref()?;
    let mut out: Vec<String> = Vec::new();

    let reasons: Vec<&str> = a.reasons.iter().map(|r| reason_text(*r)).collect();
    out.push(format!(
        "Verdict of the sorting: {} (score {}/100){}",
        verdict_label(a.verdict),
        a.score.round() as i64,
        if reasons.is_empty() {
            ", no defect found.".to_string()
        } else {
            format!(", because: {}.", reasons.join("; "))
        }
    ));

    // Ranks within the shoot: the engine's focus score (it judges the main
    // face, else the sharpest region), ties broken by the raw energy.
    let analysed: Vec<(&str, f32, f32, Option<f32>)> = st
        .assessments
        .iter()
        .filter_map(|(pid, x)| {
            let r = st.analyses.get(pid)?;
            let m = r.metrics.as_ref()?;
            Some((pid.as_str(), x.breakdown.focus, m.sharpness.subject.unwrap_or(m.sharpness.peak), r.aesthetic))
        })
        .collect();
    let n = analysed.len();
    let energy = metrics.sharpness.subject.unwrap_or(metrics.sharpness.peak);
    let sharper = analysed
        .iter()
        .filter(|(pid, f, e, _)| {
            *f > a.breakdown.focus || (*f == a.breakdown.focus && (*e > energy || (*e == energy && *pid < id)))
        })
        .count();
    let subject = if row.faces.is_empty() { "sharpest area" } else { "main face" };
    out.push(format!(
        "Sharpness ({subject}): {}, rank {} of {n} in this set (1 = sharpest).",
        band(a.breakdown.focus),
        sharper + 1
    ));
    let blur = metrics.sharpness.motion_blur;
    out.push(format!(
        "Motion blur: {}.",
        if blur < 0.2 {
            "none"
        } else if blur < 0.5 {
            "slight"
        } else {
            "strong"
        }
    ));

    let e = &metrics.exposure;
    let expo = if a.breakdown.exposure >= 0.85 {
        "well exposed"
    } else if e.mean_luma < 0.35 {
        if a.breakdown.exposure < 0.4 {
            "clearly too dark"
        } else {
            "a little dark"
        }
    } else if a.breakdown.exposure < 0.4 {
        "clearly too bright"
    } else {
        "a little bright"
    };
    let mut extras = Vec::new();
    if e.highlights_clipped >= 0.01 {
        extras.push(format!("{} of the pixels are blown white", pct(e.highlights_clipped)));
    }
    if e.shadows_clipped >= 0.02 {
        extras.push(format!("{} of the pixels are pure black", pct(e.shadows_clipped)));
    }
    out.push(format!(
        "Exposure: {expo}{}.",
        if extras.is_empty() { String::new() } else { format!(" ({})", extras.join(", ")) }
    ));

    // Faces: the main ones (at least 30 % of the largest's area).
    if row.faces.is_empty() {
        out.push("Faces: none detected.".into());
    } else {
        let largest = row.faces.iter().map(|f| f.area_ratio).fold(0.0f32, f32::max);
        let main: Vec<_> = row.faces.iter().filter(|f| f.area_ratio >= largest * 0.3).collect();
        let (mut open, mut closed, mut smiling, mut neutral) = (0, 0, 0, 0);
        for f in &main {
            match f.eyes_closed(EYE_OPEN_THRESHOLD) {
                Some(true) => closed += 1,
                Some(false) => open += 1,
                None => {}
            }
            if let Some(s) = f.expression.as_ref().and_then(|x| x.smile) {
                if s >= 0.5 {
                    smiling += 1
                } else {
                    neutral += 1
                }
            }
        }
        let k = main.len();
        let mut parts = vec![if k == row.faces.len() {
            format!("{k} detected")
        } else {
            format!("{} detected ({k} large enough to matter, the others small in the background)", row.faces.len())
        }];
        let mut eyes = Vec::new();
        if open > 0 {
            eyes.push(format!("{open} with eyes open"));
        }
        if closed > 0 {
            eyes.push(format!("{closed} with eyes closed"));
        }
        if k > open + closed {
            eyes.push(format!("{} unreadable", k - open - closed));
        }
        parts.push(format!("main face{}: {}", if k > 1 { "s" } else { "" }, eyes.join(", ")));
        let mut smiles = Vec::new();
        if smiling > 0 {
            smiles.push(format!("{smiling} smiling"));
        }
        if neutral > 0 {
            smiles.push(format!("{neutral} not smiling"));
        }
        if !smiles.is_empty() {
            parts.push(smiles.join(", "));
        }
        out.push(format!("Faces: {}.", parts.join("; ")));
    }

    match st.groups.iter().find(|g| g.photo_ids.len() > 1 && g.photo_ids.iter().any(|p| p == id)) {
        Some(g) => {
            let kind = match g.kind {
                GroupKind::Burst => "burst",
                GroupKind::Exact => "set of identical copies",
                GroupKind::Similar => "group of similar shots",
            };
            let size = g.photo_ids.len();
            let rank = g.photo_ids.iter().position(|p| p == id).unwrap_or(0) + 1;
            out.push(format!(
                "Similar shots: part of a {kind} of {size} photos; {}.",
                if rank == 1 {
                    "this one is the best of the group".to_string()
                } else {
                    format!("this one ranks {rank} of {size} in the group")
                }
            ));
        }
        None => out.push("Similar shots: none (unique moment in this set).".into()),
    }

    if let Some(score) = row.aesthetic {
        let higher = analysed.iter().filter(|(_, _, _, s)| s.is_some_and(|s| s > score)).count();
        let ranked = analysed.iter().filter(|(_, _, _, s)| s.is_some()).count();
        out.push(format!("Aesthetic score: rank {} of {ranked} in this set (1 = highest).", higher + 1));
    }

    // Camera settings only when the file has them: "none" made the model
    // call missing EXIF a defect.
    if let Some(x) = row.exif.as_ref() {
        let mut exif = Vec::new();
        if let Some(c) = crate::camera_name(x.camera_make.as_deref(), x.camera_model.as_deref()) {
            exif.push(c);
        }
        if let Some(l) = x.lens.as_ref().filter(|l| !l.trim().is_empty()) {
            exif.push(l.trim().to_string());
        }
        if let Some(f) = x.focal_length_mm {
            exif.push(format!("{} mm", f.round() as i64));
        }
        if let Some(f) = x.f_number {
            exif.push(format!("f/{f}"));
        }
        if let Some(t) = x.exposure_time_s.filter(|t| *t > 0.0) {
            exif.push(if t >= 1.0 { format!("{t} s") } else { format!("1/{} s", (1.0 / t).round() as i64) });
        }
        if let Some(iso) = x.iso {
            exif.push(format!("ISO {iso}"));
        }
        if !exif.is_empty() {
            out.push(format!("Camera settings: {}.", exif.join(", ")));
        }
    }

    Some((out.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n"), a.verdict))
}
