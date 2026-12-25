#![allow(dead_code)]

use crate::storage::normalize_models;

#[derive(Debug, Clone)]
pub struct RouteTarget {
    pub upstream_id: String,
    pub upstream_model: String,
}

pub fn resolve_model(
    requested: &str,
    routes: &[(String, RouteTarget)],
    default: RouteTarget,
) -> RouteTarget {
    routes
        .iter()
        .find(|(model, _)| model == requested)
        .map(|(_, target)| target.clone())
        .unwrap_or(default)
}

pub fn key_allows(models: &[String], requested: &str) -> bool {
    let models = normalize_models(models);
    models.is_empty()
        || models
            .iter()
            .any(|model| model == requested || model == "*")
}
