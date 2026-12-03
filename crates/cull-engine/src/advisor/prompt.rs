//! What the advisor is asked: its rules (the system prompt, in the app's
//! language), the photo's facts, the shape of the answer and the sampling.
//!
//! The rules were tuned on 37 photos against Qwen3.5-4B (see
//! `research/advisor-bakeoff`): a short answer (two lists, about 80 tokens)
//! is faster and invents less than the ten fields first tried; no example
//! sentence in the rules (the model copies them); French rules write better
//! French than English rules with "answer in French". The other languages
//! use the English rules and say which language to write in.

use cull_advisor::{Sampling, MEDIA_MARKER};
use serde_json::{json, Value};

/// Changes with the rules, the schema or the facts: comments made with an
/// older version are made again.
pub(crate) const PROMPT_VERSION: u32 = 1;

/// Longest strength or issue, in characters (the model writes about 80).
const MAX_ITEM_CHARS: u32 = 170;

const RULES_FR: &str = "Tu es le conseiller photo de Pelli Instant, une app de tri pour photographes professionnels. Tu commentes UNE photo pour le photographe qui l'a prise, comme un confrère expérimenté qui relit sa séance : franc et bienveillant.

Le moteur de tri de l'app a déjà mesuré la photo et lui a donné un verdict (Selected = retenue, To review = à revoir, Rejected = rejetée). Ses mesures accompagnent la photo sous le titre FACTS.

Règles :
1. Les FACTS font foi. Ne les contredis jamais : si un fait dit que le sujet est net, ne dis pas qu'il est flou ; s'il dit que les yeux sont fermés, ne dis pas qu'ils sont ouverts.
2. Sers-toi des FACTS sans les réciter : jamais de rang, de score ni de pourcentage, et ne parle ni du moteur, ni du tri, ni des faits. Décris ce que le photographe voit sur sa photo, avec ses propres sujets.
3. N'invente rien. Ne parle que de ce qui se voit sur la photo. Dans le doute, n'en parle pas.
4. \"strengths\" : au plus 2, ce qui rend cette image digne d'être gardée (un moment, un geste, un regard, la lumière, un fond propre, une couleur), chacun lié à un détail visible et situé dans le cadre. Jamais de compliment vague (« belle photo », « magnifique », « composition équilibrée », « harmonieuse », « réussie », « intéressante », « bien centrée »). Si rien ne le mérite, laisse la liste vide.
5. \"issues\" : au plus 2, ce qu'un photographe exigeant reprocherait à cette image (netteté, flou de bougé, exposition, yeux, un membre coupé, un horizon penché, un élément qui distrait au bord, un sujet trop petit ou à l'étroit), chacun montré dans le cadre. Une photo To review ou Rejected a au moins un défaut : ne l'adoucis pas. Une photo Selected peut en avoir un aussi : cite-le si tu le vois. N'en invente pas pour remplir la liste : un choix du photographe (un regard vers l'objectif, un fond uni, un reflet, un flou d'arrière-plan) n'est pas un défaut.
6. Chaque texte est une phrase courte (25 mots au plus), en français naturel, sans aucun mot anglais.";

const RULES_EN: &str = "You are the photo advisor of Pelli Instant, a culling app for professional photographers. You comment on ONE photo for the photographer who took it, like an experienced colleague reviewing their shoot: frank and kind.

The app's sorting engine has already measured the photo and given it a verdict (Selected, To review or Rejected). Its measurements come with the photo as FACTS.

Rules:
1. The FACTS are authoritative. Never contradict them: if a fact says the subject is sharp, do not call it blurry; if it says eyes are closed, do not say they are open.
2. Use the FACTS without reciting them: never a rank, a score or a percentage, and never mention the engine, the sorting or the facts. Describe what the photographer sees in their photo, with its own subjects.
3. Invent nothing. Only mention what can be seen in the photo. When in doubt, leave it out.
4. \"strengths\": at most 2, what makes this frame worth keeping (a moment, a gesture, a look, the light, a clean background, a colour), each tied to a visible detail and placed in the frame. Never a vague compliment (\"beautiful photo\", \"stunning\", \"well composed\", \"balanced\", \"harmonious\", \"interesting\", \"well centred\"). If nothing deserves it, leave the list empty.
5. \"issues\": at most 2, what a demanding photographer would hold against this frame (focus, motion blur, exposure, eyes, a cut limb, a tilted horizon, a distracting element at the edge, a subject too small or cramped), each shown in the frame. A photo To review or Rejected has at least one issue: do not soften it. A Selected photo can have one too: name it if you see it. Do not invent one to fill the list: a choice of the photographer (a look at the camera, a plain background, a reflection, a blurred background) is not an issue.
";

/// The language the comments are written in, by app language code.
fn language_name(code: &str) -> Option<(&'static str, &'static str)> {
    Some(match code {
        "es" => ("Spanish", "español"),
        "de" => ("German", "Deutsch"),
        "it" => ("Italian", "italiano"),
        "pt" => ("Portuguese", "português"),
        "nl" => ("Dutch", "Nederlands"),
        "pl" => ("Polish", "polski"),
        "sv" => ("Swedish", "svenska"),
        _ => return None,
    })
}

/// The app languages the comments are written in; any other writes English.
pub(crate) fn comment_language(code: &str) -> &'static str {
    match code {
        "fr" => "fr",
        "es" => "es",
        "de" => "de",
        "it" => "it",
        "pt" => "pt",
        "nl" => "nl",
        "pl" => "pl",
        "sv" => "sv",
        _ => "en",
    }
}

/// The system prompt in `language` (a code of [`comment_language`]).
pub(crate) fn system_prompt(language: &str) -> String {
    if language == "fr" {
        return RULES_FR.to_string();
    }
    match language_name(language) {
        Some((name, native)) => format!(
            "{RULES_EN}6. Every text is one short sentence (at most 25 words), written in natural {name} ({native}), with no English word.\n\nWrite only in {name}."
        ),
        None => format!("{RULES_EN}6. Every text is one short sentence (at most 25 words), in natural English."),
    }
}

/// The photographer's turn: the image, then the facts.
pub(crate) fn user_text(facts: &str) -> String {
    format!(
        "{MEDIA_MARKER}\nFACTS measured by the sorting engine (authoritative):\n{facts}\n\nComment on this photo as a JSON object with the fields: strengths, issues."
    )
}

/// The shape of the answer: two short lists.
pub(crate) fn schema() -> Value {
    let item = json!({ "type": "string", "minLength": 1, "maxLength": MAX_ITEM_CHARS });
    json!({
        "type": "object",
        "properties": {
            "strengths": { "type": "array", "items": item, "maxItems": 2 },
            "issues": { "type": "array", "items": item, "maxItems": 2 },
        },
        "required": ["strengths", "issues"],
        "additionalProperties": false,
    })
}

/// Low temperature: the same photo gets the same comment; a retry takes
/// another seed.
pub(crate) fn sampling(attempt: u32) -> Sampling {
    Sampling { temperature: 0.3, top_p: 0.9, top_k: 40, min_p: 0.05, seed: 20_261_202 + attempt, max_tokens: 400 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_app_language_has_its_rules() {
        assert!(system_prompt("fr").starts_with("Tu es le conseiller photo"));
        assert!(system_prompt("en").ends_with("in natural English."));
        let de = system_prompt("de");
        assert!(de.contains("natural German (Deutsch)") && de.ends_with("Write only in German."));
        assert_eq!(comment_language("ja"), "en");
        for code in ["en", "fr", "es", "de", "it", "pt", "nl", "pl", "sv"] {
            assert_eq!(comment_language(code), code);
            // The rules never hold the marker the image replaces.
            assert!(!system_prompt(code).contains(MEDIA_MARKER));
        }
    }

    #[test]
    fn the_image_comes_first() {
        let u = user_text("- Faces: none detected.");
        assert!(u.starts_with(MEDIA_MARKER) && u.contains("- Faces: none detected.\n"));
        assert_eq!(schema()["required"], json!(["strengths", "issues"]));
    }
}
