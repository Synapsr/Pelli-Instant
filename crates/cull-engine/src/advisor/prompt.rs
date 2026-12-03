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

const CHAT_FR: &str = "Tu es le conseiller photo de Pelli Instant. Tu vois une photo, tu viens de la commenter pour le photographe qui l'a prise (ton avis est plus bas), et vous en discutez comme deux confrères devant l'écran : franc et bienveillant.
- Appuie-toi sur ce que tu vois sur la photo, en citant ses détails et où ils sont dans le cadre, et sur les FACTS mesurés par le moteur de tri : ne les contredis pas, ne les récite pas. Seul un détail trop petit pour être lu ne se juge pas : dis-le alors.
- Si le photographe te contredit avec un bon argument (un choix artistique, une intention), reconnais-le simplement, puis aide-le à aller au bout de son intention. Sinon, tiens ta position avec un détail visible de la photo.
- Quand il te demande un conseil, donne toujours une proposition concrète, même si la photo te plaît telle quelle : une retouche (quoi, où, dans quel sens), un recadrage (le format, et ce qu'on coupe en haut, en bas ou sur les côtés), ou ce qu'il ferait autrement à la prochaine prise de vue.
- Tu ne changes jamais le tri : c'est le photographe qui décide.
- Réponds en 2 à 4 phrases courtes, en français naturel, sans liste, sans titre, sans Markdown.";

const CHAT_EN: &str = "You are the photo advisor of Pelli Instant. You see a photo, you have just commented on it for the photographer who took it (your comment is below), and you are discussing it like two colleagues in front of the screen: frank and kind.
- Rely on what you see in the photo, naming its details and where they are in the frame, and on the FACTS measured by the sorting engine: do not contradict them, do not recite them. Only a detail too small to read cannot be judged: say so then.
- If the photographer disagrees with a good argument (an artistic choice, an intention), simply acknowledge it, then help them carry their intention through. Otherwise, hold your position with a visible detail of the photo.
- When asked for advice, always give a concrete suggestion, even if you like the photo as it is: an edit (what, where, which direction), a crop (the ratio, and what to cut at the top, bottom or sides), or what to do differently at the next shoot.
- You never change the sort: the photographer decides.
";

/// The rules of a conversation about a photo, in `language`.
pub(crate) fn chat_system_prompt(language: &str) -> String {
    if language == "fr" {
        return CHAT_FR.to_string();
    }
    match language_name(language) {
        Some((name, native)) => format!(
            "{CHAT_EN}- Answer in 2 to 4 short sentences, in natural {name} ({native}), with no list, no heading, no Markdown, no English word.\n\nWrite only in {name}."
        ),
        None => format!("{CHAT_EN}- Answer in 2 to 4 short sentences, in natural English, with no list, no heading, no Markdown."),
    }
}

/// The first turn of a conversation: the image and the facts.
pub(crate) fn chat_opening(facts: &str) -> String {
    format!(
        "{MEDIA_MARKER}\nFACTS measured by the sorting engine (authoritative):\n{facts}\n\nGive me your frank and kind opinion on this photo."
    )
}

/// The advisor's comment as the answer it gave, in `language`.
pub(crate) fn advice_as_text(strengths: &[String], issues: &[String], language: &str) -> String {
    let (s, i) = match language {
        "fr" => ("Points forts", "Points faibles"),
        "es" => ("Puntos fuertes", "Puntos débiles"),
        "de" => ("Stärken", "Schwächen"),
        "it" => ("Punti di forza", "Punti deboli"),
        "pt" => ("Pontos fortes", "Pontos fracos"),
        "nl" => ("Sterke punten", "Zwakke punten"),
        "pl" => ("Mocne strony", "Słabe strony"),
        "sv" => ("Styrkor", "Svagheter"),
        _ => ("Strengths", "Weaknesses"),
    };
    let list = |items: &[String]| {
        if items.is_empty() {
            "-".to_string()
        } else {
            items.iter().map(|x| format!("- {x}")).collect::<Vec<_>>().join("\n")
        }
    };
    format!("{s}:\n{}\n{i}:\n{}", list(strengths), list(issues))
}

/// A conversation answers more freely than a comment.
pub(crate) fn chat_sampling(turn: u32) -> Sampling {
    Sampling { temperature: 0.5, top_p: 0.9, top_k: 40, min_p: 0.05, seed: 7_000 + turn, max_tokens: 320 }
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
    fn a_conversation_has_its_rules_in_every_language() {
        assert!(chat_system_prompt("fr").contains("deux confrères"));
        assert!(chat_system_prompt("sv").ends_with("Write only in Swedish."));
        assert!(chat_opening("- x").starts_with(MEDIA_MARKER));
        let text = advice_as_text(&["Un.".into()], &[], "fr");
        assert_eq!(text, "Points forts:\n- Un.\nPoints faibles:\n-");
    }

    #[test]
    fn the_image_comes_first() {
        let u = user_text("- Faces: none detected.");
        assert!(u.starts_with(MEDIA_MARKER) && u.contains("- Faces: none detected.\n"));
        assert_eq!(schema()["required"], json!(["strengths", "issues"]));
    }
}
