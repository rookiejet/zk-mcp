use strsim::jaro_winkler;

/// Result of tag validation against existing tags.
#[derive(Debug)]
pub enum TagValidation {
    /// Exact match with an existing tag.
    Valid(String),
    /// No exact match, but similar tags found.
    SimilarFound {
        input: String,
        candidates: Vec<TagCandidate>,
    },
    /// Completely new tag (no similar tags found).
    NewTag(String),
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TagCandidate {
    pub tag: String,
    pub score: f64,
    pub note_count: u32,
}

pub struct TagValidator {
    existing_tags: Vec<(String, u32)>,
    similarity_threshold: f64,
}

impl TagValidator {
    pub fn new(existing_tags: Vec<(String, u32)>, similarity_threshold: f64) -> Self {
        Self {
            existing_tags,
            similarity_threshold,
        }
    }

    pub fn validate(&self, tag: &str) -> TagValidation {
        // Exact match
        if let Some((name, _)) = self.existing_tags.iter().find(|(name, _)| name == tag) {
            return TagValidation::Valid(name.clone());
        }

        // Fuzzy match
        let mut candidates: Vec<TagCandidate> = self
            .existing_tags
            .iter()
            .filter_map(|(existing, count)| {
                let score = jaro_winkler(tag, existing);
                if score >= self.similarity_threshold {
                    Some(TagCandidate {
                        tag: existing.clone(),
                        score,
                        note_count: *count,
                    })
                } else {
                    None
                }
            })
            .collect();

        candidates.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        candidates.truncate(3);

        if candidates.is_empty() {
            TagValidation::NewTag(tag.to_string())
        } else {
            TagValidation::SimilarFound {
                input: tag.to_string(),
                candidates,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_validator() -> TagValidator {
        TagValidator::new(
            vec![
                ("rust".to_string(), 47),
                ("rust-ts".to_string(), 3),
                ("typescript".to_string(), 12),
                ("dev".to_string(), 30),
                ("dev/rust".to_string(), 15),
                ("mcp".to_string(), 5),
            ],
            0.85,
        )
    }

    #[test]
    fn test_exact_match() {
        let v = test_validator();
        match v.validate("rust") {
            TagValidation::Valid(tag) => assert_eq!(tag, "rust"),
            _ => panic!("expected Valid"),
        }
    }

    #[test]
    fn test_similar_found() {
        let v = test_validator();
        match v.validate("rustts") {
            TagValidation::SimilarFound { candidates, .. } => {
                assert!(!candidates.is_empty());
                // "rust" should be among candidates
                assert!(candidates.iter().any(|c| c.tag == "rust"));
            }
            _ => panic!("expected SimilarFound"),
        }
    }

    #[test]
    fn test_new_tag() {
        let v = test_validator();
        match v.validate("completely-new") {
            TagValidation::NewTag(tag) => assert_eq!(tag, "completely-new"),
            _ => panic!("expected NewTag"),
        }
    }
}
