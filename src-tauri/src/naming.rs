use crate::classification::TranscriptChunk;
use crate::project_schema::Audience;
use std::collections::{HashMap, HashSet};

pub const CANONICAL_MEETING_TYPES: [&str; 20] = [
    "Daily Standup",
    "Weekly Status",
    "Sprint Planning",
    "Sprint Review",
    "Sprint Retrospective",
    "Backlog Refinement",
    "Client Discussion",
    "Requirements Gathering",
    "Architecture Review",
    "Design Review",
    "Technical Discussion",
    "Incident Review",
    "Steering Committee",
    "Project Kickoff",
    "Knowledge Transfer",
    "Product Demo",
    "One-on-One",
    "Interview",
    "Training",
    "General Meeting",
];

fn contains_phrase(haystack_lower: &str, phrase: &str) -> bool {
    let p = phrase.to_ascii_lowercase();
    let bytes = haystack_lower.as_bytes();
    let pb = p.as_bytes();
    if pb.is_empty() || pb.len() > bytes.len() {
        return false;
    }
    let mut start = 0usize;
    while let Some(pos) = haystack_lower[start..].find(&p) {
        let abs = start + pos;
        let end = abs + pb.len();
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

pub fn classify_meeting_type(text: &str, title_hint: Option<&str>) -> String {
    let combined = match title_hint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(title) => format!("{title} {title} {text}"),
        None => text.to_string(),
    };
    let lower = combined.to_ascii_lowercase();

    struct TypeRule {
        label: &'static str,
        strong_phrases: &'static [&'static str],
        cues: &'static [&'static str],
    }

    const RULES: &[TypeRule] = &[
        TypeRule {
            label: "Daily Standup",
            strong_phrases: &["daily standup", "daily scrum", "standup", "stand-up"],
            cues: &["yesterday", "today", "blocker", "blockers", "no blockers"],
        },
        TypeRule {
            label: "Weekly Status",
            strong_phrases: &["weekly status", "weekly sync", "status report", "weekly update"],
            cues: &["weekly", "status update", "milestones", "rag status", "red amber green"],
        },
        TypeRule {
            label: "Sprint Planning",
            strong_phrases: &["sprint planning", "iteration planning"],
            cues: &["sprint goal", "story points", "capacity", "velocity", "commit to"],
        },
        TypeRule {
            label: "Sprint Review",
            strong_phrases: &["sprint review", "iteration review"],
            cues: &["sprint demo", "accepted stories", "completed stories", "stakeholder feedback"],
        },
        TypeRule {
            label: "Sprint Retrospective",
            strong_phrases: &["sprint retrospective", "retrospective", "sprint retro"],
            cues: &["what went well", "what didn't go well", "action items", "keep doing", "start stop"],
        },
        TypeRule {
            label: "Backlog Refinement",
            strong_phrases: &["backlog refinement", "backlog grooming", "story grooming"],
            cues: &["acceptance criteria", "estimate stories", "prioritize backlog", "refinement"],
        },
        TypeRule {
            label: "Client Discussion",
            strong_phrases: &["client discussion", "client call", "customer call", "client sync"],
            cues: &["client", "customer", "deliverable", "sow", "account manager"],
        },
        TypeRule {
            label: "Requirements Gathering",
            strong_phrases: &["requirements gathering", "discovery session", "requirements workshop"],
            cues: &["business requirements", "use cases", "functional spec", "brd", "user stories"],
        },
        TypeRule {
            label: "Architecture Review",
            strong_phrases: &["architecture review", "arch review", "rfc review", "adr review"],
            cues: &["architecture", "system design", "scalability", "microservices", "diagram"],
        },
        TypeRule {
            label: "Design Review",
            strong_phrases: &["design review", "ui review", "ux review", "figma review"],
            cues: &["wireframe", "mockup", "prototype", "figma", "design spec"],
        },
        TypeRule {
            label: "Technical Discussion",
            strong_phrases: &["technical discussion", "tech deep dive", "engineering sync", "tech sync"],
            cues: &["api", "database", "latency", "refactor", "schema"],
        },
        TypeRule {
            label: "Incident Review",
            strong_phrases: &["incident review", "postmortem", "post-mortem", "rca call", "sev1", "sev-1"],
            cues: &["root cause", "outage", "mitigation", "timeline", "incident"],
        },
        TypeRule {
            label: "Steering Committee",
            strong_phrases: &["steering committee", "steerco", "executive review", "qbr"],
            cues: &["executive", "sponsor", "budget approval", "governance", "roadmap signoff"],
        },
        TypeRule {
            label: "Project Kickoff",
            strong_phrases: &["project kickoff", "kickoff meeting", "kick-off"],
            cues: &["kickoff", "scope", "timeline", "introductions", "roles and responsibilities"],
        },
        TypeRule {
            label: "Knowledge Transfer",
            strong_phrases: &["knowledge transfer", "kt session", "handover session", "handoff session"],
            cues: &["walkthrough", "handover", "runbook", "onboarding", "documentation"],
        },
        TypeRule {
            label: "Product Demo",
            strong_phrases: &["product demo", "live demo", "feature demo", "demo session"],
            cues: &["demonstrate", "share my screen", "walk you through", "demo"],
        },
        TypeRule {
            label: "One-on-One",
            strong_phrases: &["one-on-one", "one on one", "1:1", "1-on-1"],
            cues: &["career growth", "feedback", "check-in", "workload", "manager"],
        },
        TypeRule {
            label: "Interview",
            strong_phrases: &["technical interview", "hiring interview", "candidate interview", "interview panel"],
            cues: &["candidate", "resume", "coding exercise", "tell me about yourself", "hiring"],
        },
        TypeRule {
            label: "Training",
            strong_phrases: &["training session", "workshop", "bootcamp", "enablement session"],
            cues: &["exercise", "hands-on", "module", "lab", "certification"],
        },
    ];

    let mut best_label = "General Meeting";
    let mut best_score = 0u32;

    for rule in RULES {
        let mut score = 0u32;
        for phrase in rule.strong_phrases {
            if contains_phrase(&lower, phrase) {
                score += 3;
            }
        }
        let mut cue_hits = 0u32;
        for cue in rule.cues {
            if contains_phrase(&lower, cue) {
                cue_hits += 1;
            }
        }
        if cue_hits >= 2 {
            score += cue_hits;
        }
        if score >= 2 && score > best_score {
            best_score = score;
            best_label = rule.label;
        }
    }

    best_label.to_string()
}

pub fn resolve_audience(
    explicit: Option<Audience>,
    confirmed_rule: Option<Audience>,
    project_default: Option<Audience>,
) -> Audience {
    if let Some(aud) = explicit {
        if aud != Audience::Unknown {
            return aud;
        }
    }
    if let Some(aud) = confirmed_rule {
        if aud != Audience::Unknown {
            return aud;
        }
    }
    project_default.unwrap_or(Audience::Unknown)
}

const STOPWORDS: &[&str] = &[
    "uh", "um", "umm", "hmm", "okay", "ok", "yeah", "yep", "nope", "basically", "actually",
    "literally", "so", "right", "like", "well", "just", "really", "very", "quite", "kind", "sort",
    "today", "yesterday", "tomorrow", "blocker", "blockers", "update", "updates", "completed",
    "complete", "deploy", "deployed", "working", "worked", "meeting", "sync", "call", "team",
    "guys", "everyone", "hello", "hi", "hey", "bye", "thanks", "thank", "please", "sorry", "sure",
    "good", "great", "fine", "done", "next", "last", "week", "daily", "weekly", "morning",
    "afternoon", "evening", "the", "and", "for", "with", "from", "that", "this", "these", "those",
    "have", "has", "had", "been", "being", "will", "would", "could", "should", "might", "shall",
    "about", "into", "over", "after", "before", "still", "also", "need", "needs", "want", "wants",
    "going", "think", "know", "make", "made", "take", "took", "give", "gave", "look", "looks",
    "here", "there", "when", "what", "where", "which", "while", "then", "than", "them", "their",
    "they", "were", "your", "ours", "some", "many", "more", "most", "much", "only", "even", "back",
    "down", "into", "onto", "upon", "around", "through", "between", "under", "again", "already",
    "yes", "not", "but", "are", "was", "can", "all", "any", "one", "two", "new", "get", "set",
    "let", "see", "try", "use", "may", "now", "out", "off", "too", "no", "we", "he", "she", "it",
    "you", "our", "his", "her", "its", "who", "how", "why", "did", "does", "doing", "talk",
    "talking", "discuss", "discussed", "discussion", "review", "planning", "status", "standup",
    "general", "project", "client", "internal", "external", "mixed",
];

fn is_ticket_token(token: &str) -> bool {
    if let Some((prefix, rest)) = token.split_once('-') {
        !prefix.is_empty()
            && prefix.chars().all(|c| c.is_ascii_alphabetic())
            && !rest.is_empty()
            && rest.chars().all(|c| c.is_ascii_digit())
    } else {
        false
    }
}

fn format_topic_token(raw: &str) -> String {
    let trimmed = raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
    if trimmed.is_empty() {
        return String::new();
    }
    let alpha_count = trimmed.chars().filter(|c| c.is_alphabetic()).count();
    let upper_count = trimmed.chars().filter(|c| c.is_uppercase()).count();
    if alpha_count >= 2 && alpha_count == upper_count && trimmed.len() <= 6 {
        return trimmed.to_string();
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase()),
        None => String::new(),
    }
}

pub fn extract_topic(
    chunks: &[TranscriptChunk],
    project_terms: &[String],
    meeting_type: &str,
    title_hint: Option<&str>,
) -> Option<String> {
    if chunks.is_empty() {
        return None;
    }

    let stopwords: HashSet<&str> = STOPWORDS.iter().copied().collect();
    let mut excluded: HashSet<String> = HashSet::new();
    for word in meeting_type.split(|c: char| !c.is_alphanumeric()) {
        let lower = word.to_lowercase();
        if !lower.is_empty() {
            excluded.insert(lower);
        }
    }

    let mut boosted_terms: HashSet<String> = HashSet::new();
    for term in project_terms {
        for word in term.split(|c: char| !c.is_alphanumeric()) {
            let lower = word.to_lowercase();
            if lower.len() >= 2 && !stopwords.contains(lower.as_str()) {
                boosted_terms.insert(lower);
            }
        }
    }

    // Collect all words actually present in transcript chunks (strictly extractive).
    let mut transcript_words_lower: HashSet<String> = HashSet::new();
    let mut unigram_counts: HashMap<String, (usize, String)> = HashMap::new();
    let mut bigram_counts: HashMap<String, (usize, String)> = HashMap::new();

    for chunk in chunks {
        let raw_tokens: Vec<&str> = chunk
            .text
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ';' | ':' | '!' | '?' | '(' | ')' | '"' | '[' | ']'))
            .filter(|t| !t.is_empty())
            .collect();

        let mut content_run: Vec<(String, String)> = Vec::new();
        for tok in raw_tokens {
            let clean = tok.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
            if clean.is_empty() || is_ticket_token(clean) {
                content_run.clear();
                continue;
            }
            let lower = clean.to_lowercase();
            transcript_words_lower.insert(lower.clone());

            let is_acronym = clean.len() >= 2
                && clean.len() <= 6
                && clean.chars().all(|c| c.is_ascii_uppercase());
            let min_len_ok = is_acronym || clean.chars().count() >= 3;
            let has_alpha = clean.chars().any(|c| c.is_alphabetic());

            if !has_alpha
                || !min_len_ok
                || stopwords.contains(lower.as_str())
                || excluded.contains(&lower)
            {
                content_run.clear();
                continue;
            }

            let formatted = format_topic_token(clean);
            if formatted.is_empty() {
                content_run.clear();
                continue;
            }

            let entry = unigram_counts
                .entry(lower.clone())
                .or_insert_with(|| (0, formatted.clone()));
            entry.0 += 1;

            if let Some((prev_lower, prev_fmt)) = content_run.last() {
                if prev_lower != &lower {
                    let key = format!("{prev_lower} {lower}");
                    let display = format!("{prev_fmt} {formatted}");
                    let b = bigram_counts.entry(key).or_insert((0, display));
                    b.0 += 1;
                }
            }
            content_run.push((lower, formatted));
        }
    }

    // If title_hint has specific words that are ALL grounded in the transcript, prefer them.
    if let Some(hint) = title_hint.map(str::trim).filter(|s| !s.is_empty()) {
        let mut grounded: Vec<String> = Vec::new();
        for tok in hint.split(|c: char| !c.is_alphanumeric() && c != '-') {
            let lower = tok.to_lowercase();
            if lower.is_empty()
                || stopwords.contains(lower.as_str())
                || excluded.contains(&lower)
                || is_ticket_token(tok)
            {
                continue;
            }
            if transcript_words_lower.contains(&lower) {
                let fmt = format_topic_token(tok);
                if !fmt.is_empty() {
                    grounded.push(fmt);
                }
            }
        }
        if !grounded.is_empty() && grounded.len() <= 4 {
            return Some(grounded.join(" "));
        }
    }

    // Score bigrams first (prefer domain 2-word phrases like "Azure Migration" or "Gateway Cutover").
    let mut best_bigram: Option<(f64, String)> = None;
    for (key, (count, display)) in &bigram_counts {
        let boost: f64 = key
            .split_whitespace()
            .filter(|w| boosted_terms.contains(*w))
            .count() as f64
            * 1.5;
        let score = (*count as f64) * 2.0 + boost;
        if best_bigram
            .as_ref()
            .is_none_or(|(best_s, best_d)| score > *best_s || (score == *best_s && display < best_d))
        {
            best_bigram = Some((score, display.clone()));
        }
    }

    let mut best_unigram: Option<(f64, String)> = None;
    for (key, (count, display)) in &unigram_counts {
        let is_acronym = display.len() >= 2
            && display.len() <= 6
            && display.chars().all(|c| c.is_ascii_uppercase());
        let boost = if boosted_terms.contains(key) { 1.5 } else { 0.0 }
            + if is_acronym { 1.25 } else { 0.0 };
        let score = (*count as f64) + boost;
        if best_unigram
            .as_ref()
            .is_none_or(|(best_s, best_d)| score > *best_s || (score == *best_s && display < best_d))
        {
            best_unigram = Some((score, display.clone()));
        }
    }

    match (best_bigram, best_unigram) {
        (Some((bs, bd)), Some((us, ud))) => {
            if bs >= us + 0.5 {
                Some(bd)
            } else {
                Some(ud)
            }
        }
        (Some((_, bd)), None) => Some(bd),
        (None, Some((_, ud))) => Some(ud),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(text: &str) -> TranscriptChunk {
        TranscriptChunk {
            section_idx: 0,
            text: text.to_string(),
            segment_indices: vec![0],
            token_count: text.split_whitespace().count(),
        }
    }

    #[test]
    fn canonical_types_has_all_20_and_isolated_words_fall_back_to_general() {
        assert_eq!(CANONICAL_MEETING_TYPES.len(), 20);
        assert_eq!(
            classify_meeting_type("We mentioned sprint briefly.", None),
            "General Meeting"
        );
        assert_eq!(
            classify_meeting_type("Quick status check.", None),
            "General Meeting"
        );
        assert_eq!(
            classify_meeting_type(
                "Yesterday we completed PHX-482. Today we deploy UAT. No blockers.",
                None
            ),
            "Daily Standup"
        );
        assert_eq!(
            classify_meeting_type("Let's do our sprint planning and check story points.", None),
            "Sprint Planning"
        );
        assert_eq!(
            classify_meeting_type("Welcome to the architecture review for the gateway.", None),
            "Architecture Review"
        );
        assert_eq!(
            classify_meeting_type("Postmortem: root cause of the outage and mitigation.", None),
            "Incident Review"
        );
    }

    #[test]
    fn resolve_audience_respects_precedence_and_never_uses_channels() {
        assert_eq!(
            resolve_audience(
                Some(Audience::Internal),
                Some(Audience::External),
                Some(Audience::Mixed)
            ),
            Audience::Internal
        );
        assert_eq!(
            resolve_audience(
                Some(Audience::Unknown),
                Some(Audience::External),
                Some(Audience::Internal)
            ),
            Audience::External
        );
        assert_eq!(
            resolve_audience(None, None, Some(Audience::Mixed)),
            Audience::Mixed
        );
        assert_eq!(resolve_audience(None, None, None), Audience::Unknown);
    }

    #[test]
    fn extract_topic_filters_fillers_and_never_fabricates_words() {
        let fillers = vec![chunk("Um, uh, okay, yeah, basically actually so right like")];
        assert_eq!(extract_topic(&fillers, &[], "General Meeting", None), None);

        let uat = vec![chunk(
            "Yesterday we completed PHX-482. Today we deploy UAT. No blockers.",
        )];
        assert_eq!(
            extract_topic(&uat, &["Phoenix".into()], "Daily Standup", None).as_deref(),
            Some("UAT")
        );

        let migration = vec![chunk(
            "We need to finalize Azure Migration milestones before Azure Migration cutover.",
        )];
        let topic = extract_topic(
            &migration,
            &["Azure".into()],
            "Design Review",
            Some("Unseen Fabricated Title"),
        )
        .unwrap();
        assert_eq!(topic, "Azure Migration");
        assert!(!topic.contains("Fabricated"));
    }
}
