//! Genres. A song's genre tag can hold several, written `Genre1//Genre2//Genre3` (or `Rock; Pop`, or as
//! several separate values in tags that allow that). Everything that filters, counts or ranks by genre
//! goes through [`split`], so each genre is read on its own, the same way everywhere.
//!
//! A single `/` or `-` is part of a name ("R&B/Soul", "Hip-Hop/Rap" stay whole): only `//`, `;`, a
//! new line and the NUL byte some taggers use between values separate genres.

/// The separator this app writes between genres.
pub const SEP: &str = "//";

/// The genres in a raw tag value, trimmed, each once (case-insensitively, first spelling kept), in order.
pub fn split(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.split(['\0', ';', '\n', '\r']).flat_map(|p| p.split(SEP)) {
        let g = part.trim();
        if g.is_empty() || out.iter().any(|x| x.eq_ignore_ascii_case(g) || x.to_lowercase() == g.to_lowercase()) {
            continue;
        }
        out.push(g.to_owned());
    }
    out
}

/// Genres joined the way they are stored.
pub fn join<S: AsRef<str>>(genres: &[S]) -> String {
    genres.iter().map(|g| g.as_ref().trim()).filter(|g| !g.is_empty()).collect::<Vec<_>>().join(SEP)
}

/// Whether `raw` holds the genre `name` (whole name, ignoring case).
pub fn has(raw: &str, name: &str) -> bool {
    let want = name.trim().to_lowercase();
    !want.is_empty() && split(raw).iter().any(|g| g.to_lowercase() == want)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_slash_semicolon_and_nul_separate_genres() {
        assert_eq!(split("Rock//Pop//Jazz//Blues"), ["Rock", "Pop", "Jazz", "Blues"]);
        assert_eq!(split("Rock; Pop"), ["Rock", "Pop"]);
        assert_eq!(split("Rock\0Pop\0"), ["Rock", "Pop"]);
        assert_eq!(split("Rock\nPop"), ["Rock", "Pop"]);
        assert_eq!(split(" Rock // Pop ;; // "), ["Rock", "Pop"]);
    }

    #[test]
    fn a_single_slash_or_dash_stays_inside_a_name() {
        assert_eq!(split("R&B/Soul//Hip-Hop/Rap"), ["R&B/Soul", "Hip-Hop/Rap"]);
        assert_eq!(split("Drum & Bass"), ["Drum & Bass"]);
    }

    #[test]
    fn repeats_are_dropped_ignoring_case_and_the_first_spelling_wins() {
        assert_eq!(split("Pop//pop//K-Pop//POP"), ["Pop", "K-Pop"]);
    }

    #[test]
    fn empty_and_blank_tags_have_no_genres() {
        assert!(split("").is_empty());
        assert!(split("  //  ; ").is_empty());
    }

    #[test]
    fn join_and_has_round_trip() {
        let g = split("Rock//Pop");
        assert_eq!(join(&g), "Rock//Pop");
        assert!(has("Rock//K-Pop", "k-pop"));
        assert!(!has("Rock//K-Pop", "Pop"), "a genre is matched whole, not as a part of another");
        assert!(!has("Rock", ""));
    }
}
