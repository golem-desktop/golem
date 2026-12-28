/// Cuts streamed text into sentences, so the voice can start before the answer is complete.
#[derive(Default)]
pub struct Sentences {
    pending: String,
    in_code: bool,
}

const ABBREVIATIONS: &[&str] = &[
    "m.", "mme.", "dr.", "mr.", "mrs.", "p.", "ex.", "etc.", "e.g.", "i.e.",
];

impl Sentences {
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.pending.push_str(text);
        let mut out = Vec::new();
        while let Some(end) = boundary(&self.pending) {
            let rest = self.pending.split_off(end);
            let sentence = std::mem::replace(&mut self.pending, rest);
            out.extend(self.clean(&sentence));
        }
        out
    }

    pub fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.pending);
        let last = self.clean(&rest);
        self.in_code = false;
        last
    }

    fn clean(&mut self, s: &str) -> Option<String> {
        if s.trim_start().starts_with("```") {
            self.in_code = !self.in_code;
            return None;
        }
        if self.in_code {
            return None;
        }
        let s = spoken(s);
        s.chars().any(char::is_alphanumeric).then_some(s)
    }
}

fn boundary(s: &str) -> Option<usize> {
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\n' {
            return Some(i + 1);
        }
        if matches!(c, '.' | '!' | '?' | '…') {
            let &(next, after) = chars.peek()?;
            if !after.is_whitespace() {
                continue;
            }
            let word = s[..next].rsplit(char::is_whitespace).next().unwrap_or("");
            if ABBREVIATIONS.contains(&word.to_lowercase().as_str()) {
                continue;
            }
            return Some(next);
        }
    }
    None
}

/// Drops the Markdown and the parts nobody wants read aloud.
fn spoken(s: &str) -> String {
    let s = s.trim();
    let s = s.trim_start_matches(['#', '>', '-', '*', '|', ' ']);
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        let link = rest[open..]
            .find("](")
            .and_then(|m| rest[open + m..].find(')').map(|e| (open + m, open + m + e)));
        let Some((mid, end)) = link else { break };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..mid]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out.split_whitespace()
        .filter(|w| !w.starts_with("http://") && !w.starts_with("https://"))
        .collect::<Vec<_>>()
        .join(" ")
        .replace(['*', '`', '|'], "")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(chunks: &[&str]) -> Vec<String> {
        let mut s = Sentences::default();
        let mut out: Vec<String> = chunks.iter().flat_map(|c| s.push(c)).collect();
        out.extend(s.finish());
        out
    }

    #[test]
    fn splits_a_stream() {
        assert_eq!(
            all(&["C'est fa", "it. Il est 7.5 ", "heures ! Autre", " chose ?"]),
            ["C'est fait.", "Il est 7.5 heures !", "Autre chose ?"]
        );
        assert_eq!(
            all(&["Demande à M. Martin. Merci"]),
            ["Demande à M. Martin.", "Merci"]
        );
    }

    #[test]
    fn drops_markdown_and_code() {
        assert_eq!(
            all(&["## Titre\n- **Un** [lien](https://x.y/z) ici\n```sh\nrm -rf x\n```\nFin"]),
            ["Titre", "Un lien ici", "Fin"]
        );
        assert_eq!(
            all(&["Voir https://example.com maintenant."]),
            ["Voir maintenant."]
        );
        assert!(all(&["---\n\n***\n"]).is_empty());
    }
}
