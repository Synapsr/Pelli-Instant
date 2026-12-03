//! The advisor's answer, read and tidied before anyone sees it: the JSON
//! parsed, placeholders and empty compliments dropped, sentences
//! capitalised and closed. An answer in the wrong script or language, or a
//! photo To review or Rejected left without any issue, is asked again once
//! (another seed).

use cull_types::Verdict;
use serde::{Deserialize, Serialize};

/// A comment on a photo (contract `Advice`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Advice {
    /// What makes the frame worth keeping, at most 2.
    pub strengths: Vec<String>,
    /// What a demanding photographer would hold against it, at most 2.
    pub issues: Vec<String>,
}

/// The answer, tidied; `retry` says why it is worth asking again.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cleaned {
    pub advice: Advice,
    pub retry: Option<&'static str>,
}

#[derive(Deserialize)]
struct Raw {
    #[serde(default)]
    strengths: Vec<String>,
    #[serde(default)]
    issues: Vec<String>,
}

/// Said instead of nothing (lowercase, without the final dot).
const PLACEHOLDERS: &[&str] = &[
    "null",
    "none",
    "n/a",
    "na",
    "-",
    "nothing",
    "nothing to report",
    "not visible",
    "non visible",
    "rien",
    "rien à signaler",
    "aucun",
    "aucune",
    "ninguno",
    "ninguna",
    "nada",
    "nessuno",
    "nulla",
    "keine",
    "kein",
    "nichts",
    "nenhum",
    "nenhuma",
    "geen",
    "brak",
    "inga",
    "ingen",
];

/// Empty compliments, in the app's languages: a strength made of one is no
/// strength (rule 4 of the prompt, which the model sometimes forgets).
const VAGUE: &[&str] = &[
    // fr
    "belle photo",
    "belle image",
    "magnifique",
    "superbe",
    "réussie",
    "bien composée",
    "composition équilibrée",
    "harmonieuse",
    "harmonieux",
    "intéressante",
    "bien centrée",
    "bien centré",
    // en
    "beautiful photo",
    "beautiful image",
    "stunning",
    "great shot",
    "nice shot",
    "well composed",
    "balanced composition",
    "harmonious",
    "well centered",
    "well centred",
    // es, it, pt
    "foto preciosa",
    "bonita foto",
    "bien compuesta",
    "composición equilibrada",
    "bella foto",
    "ben composta",
    "composizione equilibrata",
    "foto linda",
    "bem composta",
    "composição equilibrada",
    // de, nl, pl, sv
    "schönes foto",
    "gut komponiert",
    "ausgewogene komposition",
    "mooie foto",
    "goed gecomponeerd",
    "evenwichtige compositie",
    "piękne zdjęcie",
    "dobrze skomponowane",
    "vacker bild",
    "välkomponerad",
];

/// What the rules forbid to mention (the engine and its numbers).
const ENGINE_WORDS: &[&str] = &["facts", "moteur de tri", "sorting engine", "the engine", "le moteur", "score", "%"];

/// English words that give English text away in another language.
const ENGLISH_MARKERS: &[&str] = &[" the ", " and ", " with ", " is ", " are ", " of the ", " in the "];

fn normalise(s: &str) -> String {
    s.trim().trim_end_matches(['.', '!', '…']).trim().to_lowercase()
}

/// A letter of another script than the Latin one (the model sometimes
/// slips a Chinese character into a French sentence).
fn foreign_script(s: &str) -> bool {
    s.chars().any(|c| {
        c.is_alphabetic()
            && !matches!(c as u32,
                0x0041..=0x024F   // Latin, Latin-1, Latin Extended A/B (é, ł, å…)
                | 0x1E00..=0x1EFF // Latin Extended Additional
            )
    })
}

/// One sentence, tidied; `None` when it says nothing worth showing.
fn tidy(item: &str, strength: bool) -> Option<String> {
    let mut s: String = item.split_whitespace().collect::<Vec<_>>().join(" ");
    s = s.trim_start_matches(['-', '•', '*', ' ']).trim().to_string();
    let lower = normalise(&s);
    if lower.chars().count() < 4 || PLACEHOLDERS.contains(&lower.as_str()) {
        return None;
    }
    if ENGINE_WORDS.iter().any(|w| lower.contains(w)) {
        return None;
    }
    if strength && VAGUE.iter().any(|w| lower.contains(w)) {
        return None;
    }
    let mut chars = s.chars();
    let first = chars.next()?;
    s = first.to_uppercase().chain(chars).collect();
    if !s.ends_with(['.', '!', '?', '…']) {
        s.push('.');
    }
    Some(s)
}

fn tidy_list(items: Vec<String>, strength: bool, foreign: &mut bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if foreign_script(&item) {
            *foreign = true;
            continue;
        }
        if let Some(s) = tidy(&item, strength) {
            if !out.iter().any(|o| o.to_lowercase() == s.to_lowercase()) {
                out.push(s);
            }
        }
        if out.len() == 2 {
            break;
        }
    }
    out
}

/// Read the model's answer for a photo of verdict `verdict`, written in
/// `language` (an app language code).
pub(crate) fn clean(text: &str, verdict: Verdict, language: &str) -> Result<Cleaned, String> {
    let raw: Raw =
        serde_json::from_str(text.trim()).map_err(|e| format!("the answer is not the expected JSON: {e}"))?;
    let mut foreign = false;
    let advice = Advice {
        strengths: tidy_list(raw.strengths, true, &mut foreign),
        issues: tidy_list(raw.issues, false, &mut foreign),
    };
    let all = format!(
        " {} ",
        advice.strengths.iter().chain(&advice.issues).cloned().collect::<Vec<_>>().join(" ").to_lowercase()
    );
    let english = language != "en" && ENGLISH_MARKERS.iter().filter(|w| all.contains(*w)).count() >= 2;
    let retry = if foreign {
        Some("another script")
    } else if english {
        Some("written in English")
    } else if verdict != Verdict::Keep && advice.issues.is_empty() {
        Some("no issue on a photo to review or rejected")
    } else {
        None
    };
    Ok(Cleaned { advice, retry })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_are_tidied_and_empty_ones_dropped() {
        let text = r#"{"strengths":["la petite fille sourit au centre","Belle photo, composition équilibrée.","null"],
                       "issues":["  le ciel est brûlé en haut   à droite ","rien à signaler","le score est bas"]}"#;
        let c = clean(text, Verdict::Keep, "fr").unwrap();
        assert_eq!(c.advice.strengths, ["La petite fille sourit au centre."]);
        assert_eq!(c.advice.issues, ["Le ciel est brûlé en haut à droite."]);
        assert_eq!(c.retry, None);
    }

    #[test]
    fn a_rejected_photo_without_issue_or_a_foreign_script_is_asked_again() {
        let c = clean(r#"{"strengths":["Le regard du père."],"issues":[]}"#, Verdict::Reject, "fr").unwrap();
        assert!(c.retry.is_some());
        let c = clean(r#"{"strengths":["Le visage imp击 est net."],"issues":["Trop sombre."]}"#, Verdict::Keep, "fr")
            .unwrap();
        assert_eq!(c.retry, Some("another script"));
        assert!(c.advice.strengths.is_empty());
        let c = clean(
            r#"{"strengths":["The light on the face is soft and the background is clean."],"issues":[]}"#,
            Verdict::Keep,
            "fr",
        )
        .unwrap();
        assert_eq!(c.retry, Some("written in English"));
        let c = clean(r#"{"strengths":["Łódź, światło jest miękkie."],"issues":[]}"#, Verdict::Keep, "pl").unwrap();
        assert_eq!(c.retry, None);
    }

    #[test]
    fn at_most_two_and_no_duplicate() {
        let c = clean(r#"{"strengths":["Un.","un.","Deux points.","Trois points."],"issues":[]}"#, Verdict::Keep, "fr");
        // "Un." is too short to say anything.
        assert_eq!(c.unwrap().advice.strengths, ["Deux points.", "Trois points."]);
        assert!(clean("not json", Verdict::Keep, "fr").is_err());
    }
}
