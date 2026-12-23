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
    warn_on_new_tag: bool,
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
    /// Advisory notes (new tags when `warn_on_new_tag` is set).
    /// Never blocks a tag by itself.
    pub warnings: Vec<String>,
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
            warn_on_new_tag: config.warn_on_new_tag,
        }
    }

    pub fn process(&self, input_tags: &[String]) -> TagResult {
        let mut result = TagResult {
            accepted: vec![],
            needs_review: vec![],
            new_tags: vec![],
            transformations: vec![],
            warnings: vec![],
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
                TagValidation::NewTag(t) => {
                    if self.warn_on_new_tag {
                        result
                            .warnings
                            .push(format!("new tag \"{}\" not in existing tags", t));
                    }
                    result.new_tags.push(t);
                }
            }
        }

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pipeline() -> TagPipeline {
        let config = TagsConfig::default();
        let existing = vec![
            ("rust".to_string(), 20),
            ("dev".to_string(), 100),
            ("typescript".to_string(), 5),
            ("playcanvas".to_string(), 10),
        ];
        TagPipeline::new(&config, existing)
    }

    #[test]
    fn test_pipeline_normalize_and_accept() {
        let pipeline = test_pipeline();
        let result = pipeline.process(&["Rust".to_string()]);
        assert!(result.accepted.contains(&"rust".to_string()));
        assert!(result.new_tags.is_empty());
        assert!(result.needs_review.is_empty());
    }

    #[test]
    fn test_pipeline_alias_resolution() {
        let mut config = TagsConfig::default();
        config
            .aliases
            .insert("ts".to_string(), "typescript".to_string());
        let existing = vec![("typescript".to_string(), 5)];
        let pipeline = TagPipeline::new(&config, existing);
        let result = pipeline.process(&["ts".to_string()]);
        assert!(result.accepted.contains(&"typescript".to_string()));
    }

    #[test]
    fn test_pipeline_new_tag() {
        let pipeline = test_pipeline();
        let result = pipeline.process(&["brand-new-topic".to_string()]);
        assert!(result.new_tags.contains(&"brand-new-topic".to_string()));
        assert!(result.accepted.is_empty());
    }

    #[test]
    fn test_pipeline_warn_on_new_tag() {
        // Default config has warn_on_new_tag = true.
        let pipeline = test_pipeline();
        let result = pipeline.process(&["brand-new-topic".to_string()]);
        assert!(
            result
                .warnings
                .iter()
                .any(|w| w.contains("brand-new-topic")),
            "expected a new-tag warning, got: {:?}",
            result.warnings
        );

        let quiet = TagsConfig {
            warn_on_new_tag: false,
            ..Default::default()
        };
        let pipeline = TagPipeline::new(&quiet, vec![("rust".to_string(), 20)]);
        let result = pipeline.process(&["brand-new-topic".to_string()]);
        assert!(result.warnings.is_empty());
        assert!(result.new_tags.contains(&"brand-new-topic".to_string()));
    }

    #[test]
    fn test_pipeline_similar_found() {
        let pipeline = test_pipeline();
        // "rust" exists; "rustt" should trigger fuzzy match
        let result = pipeline.process(&["rustt".to_string()]);
        assert!(!result.needs_review.is_empty());
        assert_eq!(result.needs_review[0].normalized, "rustt");
    }

    #[test]
    fn test_pipeline_transformation_tracking() {
        let pipeline = test_pipeline();
        let result = pipeline.process(&["RUST".to_string()]);
        assert!(!result.transformations.is_empty());
        assert_eq!(result.transformations[0].original, "RUST");
        assert_eq!(result.transformations[0].result, "rust");
    }
}
