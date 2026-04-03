pub mod alias;
pub mod normalizer;
pub mod validator;

use crate::config::TagsConfig;

pub use alias::AliasMap;
pub use normalizer::TagNormalizer;
pub use validator::{TagCandidate, TagValidation, TagValidator};

/// Tag processing pipeline: Normalize → Alias → Validate.
pub struct TagPipeline {
    normalizer: TagNormalizer,
    alias_map: AliasMap,
    validator: TagValidator,
}

#[derive(Debug, serde::Serialize)]
pub struct TagResult {
    /// Tags that matched existing tags exactly.
    pub accepted: Vec<String>,
    /// Tags that need user review (similar to existing tags).
    pub needs_review: Vec<TagReviewItem>,
    /// Completely new tags.
    pub new_tags: Vec<String>,
    /// Transformations applied during normalization.
    pub transformations: Vec<TagTransformation>,
}

#[derive(Debug, serde::Serialize)]
pub struct TagReviewItem {
    pub original: String,
    pub normalized: String,
    pub candidates: Vec<TagCandidate>,
}

#[derive(Debug, serde::Serialize)]
pub struct TagTransformation {
    pub original: String,
    pub result: String,
}

impl TagPipeline {
    pub fn new(config: &TagsConfig, existing_tags: Vec<(String, u32)>) -> Self {
        Self {
            normalizer: TagNormalizer::from_config(config),
            alias_map: AliasMap::from_config(config),
            validator: TagValidator::new(existing_tags, config.similarity_threshold),
        }
    }

    pub fn process(&self, input_tags: &[String]) -> TagResult {
        let mut result = TagResult {
            accepted: vec![],
            needs_review: vec![],
            new_tags: vec![],
            transformations: vec![],
        };

        for tag in input_tags {
            let normalized = self.normalizer.normalize(tag);
            let resolved = self.alias_map.resolve(&normalized);

            if resolved != *tag {
                result.transformations.push(TagTransformation {
                    original: tag.clone(),
                    result: resolved.clone(),
                });
            }

            match self.validator.validate(&resolved) {
                TagValidation::Valid(t) => result.accepted.push(t),
                TagValidation::SimilarFound { input, candidates } => {
                    result.needs_review.push(TagReviewItem {
                        original: tag.clone(),
                        normalized: input,
                        candidates,
                    });
                }
                TagValidation::NewTag(t) => result.new_tags.push(t),
            }
        }

        result
    }
}
