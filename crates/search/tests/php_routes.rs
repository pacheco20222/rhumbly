//! Integration tests for PHP route extraction (Laravel and Yii 1.1).
#![forbid(unsafe_code)]
#![allow(clippy::expect_used)]

mod common;
#[path = "php_routes/laravel_file_claims.rs"]
mod laravel_file_claims;
#[path = "php_routes/laravel_groups.rs"]
mod laravel_groups;
#[path = "php_routes/laravel_routing.rs"]
mod laravel_routing;
#[path = "php_routes/laravel_verbs.rs"]
mod laravel_verbs;
#[path = "php_routes/support.rs"]
mod support;
#[path = "php_routes/yii.rs"]
mod yii;

#[path = "php_routes/laravel_unsupported.rs"]
mod laravel_unsupported;

#[path = "php_routes/laravel_audit.rs"]
mod laravel_audit;
