#![forbid(unsafe_code)]

use rhumbly_adapters::application::{AppCategory, AppExtraction, AppLimits, adapters};
use rhumbly_core::Certainty;

fn extract(path: &str, source: &[u8], adapter_id: &str, limits: AppLimits) -> AppExtraction {
    let Some(adapter) = adapters()
        .iter()
        .find(|adapter| adapter.descriptor().id == adapter_id && adapter.supports(path))
    else {
        return AppExtraction::default();
    };
    adapter.extract(path, source, limits)
}

fn assert_routes(path: &str, adapter_id: &str, source: &str, expected: &[(&str, &str)]) {
    let result = extract(path, source.as_bytes(), adapter_id, AppLimits::default());
    assert!(!result.truncated, "unexpected truncation for {path}");
    let mut routes: Vec<_> = result
        .facts
        .iter()
        .filter(|fact| fact.category == AppCategory::Route)
        .map(|fact| {
            assert_eq!(fact.adapter_id, adapter_id);
            assert!(matches!(
                fact.certainty,
                Certainty::Explicit | Certainty::Inferred
            ));
            let range = fact.byte_range;
            let evidence = source.get(range.start() as usize..range.end() as usize);
            let literal = fact.name.rsplit('/').next();
            assert!(
                evidence
                    .zip(literal)
                    .is_some_and(|(evidence, literal)| evidence.contains(literal)),
                "{fact:?}: {evidence:?}"
            );
            (fact.name.as_str(), fact.target.as_deref().unwrap_or(""))
        })
        .collect();
    routes.sort_unstable();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    assert_eq!(routes, expected, "{path}");
}

#[test]
fn rust_extracts_axum_methods_and_actix_attributes() {
    assert_routes(
        "main.rs",
        "rhumbly.framework.rust_web/1",
        r#"
        use axum::{Router, routing::get};
        use actix_web::post;

        fn router() -> Router {
            Router::new().route("/axum", get(list))
        }

        fn actix() {
            actix_web::App::new().route("/actix-builder", actix_web::web::get().to(list));
        }

        #[post("/actix")]
        async fn add() {}

        fn unrelated() {
            other.route("/ignored", get(list));
            Router::new().route(dynamic_path, get(list));
        }
        "#,
        &[
            ("/axum", "GET"),
            ("/actix", "POST"),
            ("/actix-builder", "GET"),
        ],
    );
}

#[test]
fn javascript_extracts_express_and_fastify_routes() {
    assert_routes(
        "server.js",
        "rhumbly.framework.script_web/1",
        r#"
        const express = require("express");
        const fastify = require("fastify");
        const app = express();
        const server = fastify();
        app.get("/café", list);
        server.post("/fastify", create);
        app.get(dynamicPath, list);
        other.get("/ignored", list);
        // app.get("/comment", list);
        const sample = 'app.get("/string", list)';
        "#,
        &[("/café", "GET"), ("/fastify", "POST")],
    );
}

#[test]
fn typescript_combines_nest_controller_and_method_paths() {
    assert_routes(
        "items.controller.ts",
        "rhumbly.framework.script_web/1",
        r#"
        import { Controller, Get } from "@nestjs/common";

        @Controller("items")
        class ItemsController {
            @Get(":id")
            item() {}
        }
        "#,
        &[("/items/:id", "GET")],
    );
}

#[test]
fn python_extracts_fastapi_and_flask_decorators() {
    assert_routes(
        "server.py",
        "rhumbly.framework.python_web/1",
        r#"
from fastapi import FastAPI
from flask import Flask

api = FastAPI()
web = Flask(__name__)

@api.get("/fastapi")
def view():
    pass

@web.route("/flask", methods=["POST"])
def create():
    pass

@other.get("/ignored")
def ignored():
    pass
"#,
        &[("/fastapi", "GET"), ("/flask", "POST")],
    );
}

#[test]
fn go_extracts_net_http_gin_and_echo_registrations() {
    assert_routes(
        "server.go",
        "rhumbly.framework.go_web/1",
        r#"
package server

import (
    "net/http"
    "github.com/gin-gonic/gin"
    "github.com/labstack/echo/v4"
)

func register() {
    http.HandleFunc("/stdlib", list)
    http.HandleFunc("DELETE /widgets/{id}", remove)
    r := gin.Default()
    r.GET("/gin", list)
    e := echo.New()
    e.POST("/echo", create)
    other.GET("/ignored", list)
}
"#,
        &[
            ("/stdlib", ""),
            ("/widgets/{id}", "DELETE"),
            ("/gin", "GET"),
            ("/echo", "POST"),
        ],
    );
}

#[test]
fn javascript_routes_obey_input_depth_and_fact_limits() {
    let source = br#"
        const express = require("express");
        const app = express();
        app.get("/first", list);
        app.get("/second", list);
    "#;
    let limited = |limits| {
        extract(
            "server.js",
            source,
            "rhumbly.framework.script_web/1",
            limits,
        )
    };

    let oversized = limited(AppLimits {
        max_input_bytes: source.len() - 1,
        ..AppLimits::default()
    });
    assert!(oversized.truncated);
    assert!(oversized.facts.is_empty());

    let shallow = limited(AppLimits {
        max_depth: 1,
        ..AppLimits::default()
    });
    assert!(shallow.truncated);
    assert!(shallow.facts.is_empty());

    let capped = limited(AppLimits {
        max_facts: 1,
        ..AppLimits::default()
    });
    assert!(capped.truncated);
    assert_eq!(capped.facts.len(), 1);
}

#[test]
fn laravel_match_rejects_invalid_verbs_and_bounded_inputs_leave_a_trace() {
    let methods = "'GET',".repeat(17);
    let path = "/".repeat(4_097);
    for route in [
        "Route::match(['bogus'], '/short', 'A@b');".to_owned(),
        format!("Route::match([{methods}], '/short', 'A@b');"),
        format!("Route::match(['GET', 'POST'], '{path}x', 'A@b');"),
    ] {
        let source = format!("<?php {route} Route::get('/kept', 'A@b');");
        let result = extract(
            "routes/web.php",
            source.as_bytes(),
            "rhumbly.framework.php_web/1",
            AppLimits::default(),
        );
        assert!(result.truncated, "missing coverage trace for {route:.80}");
        assert_eq!(result.facts.len(), 1, "unexpected facts for {route:.80}");
        assert_eq!(result.facts[0].name, "/kept");
    }
}
