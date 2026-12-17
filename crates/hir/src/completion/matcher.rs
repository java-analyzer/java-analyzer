//! Identifier matching and prefix/CamelCase scoring for code completion.

/// Match quality tier between a typed prefix and a candidate identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MatchScore {
    ExactPrefix = 0,
    CaseInsensitivePrefix = 1,
    CamelCaseHump = 2,
}

#[inline]
fn char_eq_ignore_case(a: char, b: char) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(&b)
    } else {
        a.to_lowercase().eq(b.to_lowercase())
    }
}

/// Scores how `query` matches `candidate` across exact prefix, case-insensitive prefix, and
/// CamelCase hump tiers.
#[must_use]
pub fn match_identifier(query: &str, candidate: &str) -> Option<MatchScore> {
    if query.is_empty() || candidate.starts_with(query) {
        return Some(MatchScore::ExactPrefix);
    }

    let q_chars: Vec<char> = query.chars().collect();
    let c_chars: Vec<char> = candidate.chars().collect();
    if c_chars.len() < q_chars.len() {
        return None;
    }

    if q_chars
        .iter()
        .zip(c_chars.iter())
        .all(|(&q, &c)| char_eq_ignore_case(q, c))
    {
        return Some(MatchScore::CaseInsensitivePrefix);
    }

    // CamelCase hump matching:
    // - First char matches case-sensitively if `query` starts uppercase, else case-insensitively.
    let (&q0, &c0) = (q_chars.first()?, c_chars.first()?);
    let first_ok = if q0.is_uppercase() {
        c0 == q0
    } else {
        char_eq_ignore_case(q0, c0)
    };
    if !first_ok {
        return None;
    }

    let mut qi = 1usize;
    let mut ci = 1usize;

    while qi < q_chars.len() {
        let q = *q_chars.get(qi)?;
        if q.is_uppercase() {
            // Find end of lowercase/non-uppercase tail belonging to this uppercase hump.
            let mut seg_end = qi + 1;
            while let Some(&next_q) = q_chars.get(seg_end) {
                if next_q.is_uppercase() {
                    break;
                }
                seg_end += 1;
            }
            let tail = &q_chars[qi + 1..seg_end];
            let mut matched_pos = None;
            for pos in ci..c_chars.len() {
                if *c_chars.get(pos)? != q {
                    continue;
                }
                let tail_end = pos + 1 + tail.len();
                if tail_end > c_chars.len() {
                    break;
                }
                let tail_matches = c_chars[pos + 1..tail_end]
                    .iter()
                    .zip(tail.iter())
                    .all(|(&c, &t)| char_eq_ignore_case(t, c));
                if tail_matches {
                    matched_pos = Some(tail_end);
                    break;
                }
            }
            ci = matched_pos?;
            qi = seg_end;
        } else {
            let &c = c_chars.get(ci)?;
            if !char_eq_ignore_case(q, c) {
                return None;
            }
            ci += 1;
            qi += 1;
        }
    }

    Some(MatchScore::CamelCaseHump)
}
