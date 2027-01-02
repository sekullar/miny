//! Tag parsing for `@name` and `@hepsi` mentions in room messages.

use std::ops::Range;

use crate::seat::{fold_name, is_name_char};

/// A parsed `@` mention inside a message.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Tag {
    /// `@hepsi` (any case/Turkish-I variant): targets every other agent in the room.
    All,
    /// `@name`: folded target nickname.
    Name(String),
}

/// Extracts all `@` tags from `text`.
///
/// An `@` starts a tag only at the beginning of `text` or immediately after a non-alphanumeric
/// character (so email addresses like `ali@bıdık.com` are ignored). The tag name consumes
/// allowed nickname characters (`alphanumeric`, `'-'`, `'_'`) and stops at the first other
/// character (so Turkish suffixes like `@Bıdık'a` and parentheses like `(@Jöle)` work).
pub fn parse_tags(text: &str) -> Vec<Tag> {
    tag_spans(text).into_iter().map(|(_, tag)| tag).collect()
}

/// The tags of [`parse_tags`] with their place in `text`, `@` included.
pub fn tag_spans(text: &str) -> Vec<(Range<usize>, Tag)> {
    let mut tags = Vec::new();
    let mut chars = text.char_indices().peekable();
    let mut prev: Option<char> = None;

    while let Some((start, c)) = chars.next() {
        if c != '@' || prev.is_some_and(char::is_alphanumeric) {
            prev = Some(c);
            continue;
        }
        prev = Some('@');
        let mut end = start + 1;
        while let Some(&(at, next)) = chars.peek().filter(|(_, next)| is_name_char(*next)) {
            end = at + next.len_utf8();
            prev = Some(next);
            chars.next();
        }
        let folded = fold_name(text.get(start + 1..end).unwrap_or_default());
        if folded == "hepsi" {
            tags.push((start..end, Tag::All));
        } else if !folded.is_empty() {
            tags.push((start..end, Tag::Name(folded)));
        }
    }

    tags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_ignore_mail_and_accept_suffixes() {
        assert_eq!(parse_tags("ali@bıdık.com"), vec![]);
        assert_eq!(
            parse_tags("@Bıdık'a sor (@Jöle)"),
            vec![Tag::Name("bidik".into()), Tag::Name("jöle".into())]
        );
        assert_eq!(parse_tags("@HEPSİ bakın"), vec![Tag::All]);
    }

    #[test]
    fn tags_edge_cases_never_panic() {
        assert_eq!(parse_tags(""), vec![]);
        assert_eq!(parse_tags("@"), vec![]);
        assert_eq!(parse_tags("@ @"), vec![]);
        assert_eq!(parse_tags("@@Bıdık"), vec![Tag::Name("bidik".into())]);
        assert_eq!(parse_tags("@Bıdık@Jöle"), vec![Tag::Name("bidik".into())]);
        assert_eq!(parse_tags("a-b@c.com"), vec![]);
        assert_eq!(
            parse_tags("[@Bıdık, @Zilli]"),
            vec![Tag::Name("bidik".into()), Tag::Name("zilli".into())]
        );
    }
}
