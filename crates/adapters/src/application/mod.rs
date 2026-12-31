//! Versioned extraction of explicit application and deployment declarations.

mod frameworks;
mod infra;
pub mod php_routes;
pub mod routes;

pub const LARAVEL_ADAPTER_ID: &str = "rhumbly.framework.laravel/1";
pub const YII_ADAPTER_ID: &str = "rhumbly.framework.yii/1";

use rhumbly_core::{ByteRange, Certainty};
use serde::{Serialize, Serializer, ser::SerializeStruct};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

pub const MAX_APP_INPUT_BYTES: usize = 1 << 20;
pub(crate) const MAX_FACT_TEXT_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug)]
pub struct AppLimits {
    pub max_input_bytes: usize,
    pub max_facts: usize,
    pub max_depth: usize,
    pub timeout: Duration,
}

impl Default for AppLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: MAX_APP_INPUT_BYTES,
            max_facts: 1024,
            max_depth: 64,
            timeout: Duration::from_millis(250),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AppCategory {
    BladeComponent,
    CiAction,
    CiJob,
    CiTrigger,
    ContainerImage,
    Dependency,
    DiRegistration,
    EloquentAttribute,
    EloquentCast,
    EloquentModel,
    EloquentRelation,
    EloquentScope,
    Middleware,
    Port,
    Route,
    Service,
    View,
    ViewParameter,
    ViewReference,
}

impl AppCategory {
    pub const ALL: [Self; 19] = [
        Self::BladeComponent,
        Self::CiAction,
        Self::CiJob,
        Self::CiTrigger,
        Self::ContainerImage,
        Self::Dependency,
        Self::DiRegistration,
        Self::EloquentAttribute,
        Self::EloquentCast,
        Self::EloquentModel,
        Self::EloquentRelation,
        Self::EloquentScope,
        Self::Middleware,
        Self::Port,
        Self::Route,
        Self::Service,
        Self::View,
        Self::ViewParameter,
        Self::ViewReference,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BladeComponent => "blade_component",
            Self::CiAction => "ci_action",
            Self::CiJob => "ci_job",
            Self::CiTrigger => "ci_trigger",
            Self::ContainerImage => "container_image",
            Self::Dependency => "dependency",
            Self::DiRegistration => "di_registration",
            Self::EloquentAttribute => "eloquent_attribute",
            Self::EloquentCast => "eloquent_cast",
            Self::EloquentModel => "eloquent_model",
            Self::EloquentRelation => "eloquent_relation",
            Self::EloquentScope => "eloquent_scope",
            Self::Middleware => "middleware",
            Self::Port => "port",
            Self::Route => "route",
            Self::Service => "service",
            Self::View => "view",
            Self::ViewParameter => "view_parameter",
            Self::ViewReference => "view_reference",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct AppFact {
    #[serde(serialize_with = "serialize_range")]
    pub byte_range: ByteRange,
    /// Where the declaration itself is written, for a reader. The range can start earlier, at
    /// the group that supplies a route's prefix.
    #[serde(skip)]
    pub anchor: u64,
    pub adapter_id: &'static str,
    pub category: AppCategory,
    pub name: String,
    pub target: Option<String>,
    pub certainty: Certainty,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub middleware: Vec<String>,
    /// Set when the route's URL depends on callers. [`routes::RouteLinks`] settles it.
    #[serde(skip)]
    pub(crate) group: Option<Box<routes::RouteGroup>>,
    /// Set when a PHP route depends on cross-file inheritance or routing files.
    #[serde(skip)]
    pub(crate) php_route: Option<Box<php_routes::PhpRoute>>,
}

pub(super) fn serialize_range<S: Serializer>(
    range: &ByteRange,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut fields = serializer.serialize_struct("ByteRange", 2)?;
    fields.serialize_field("start", &range.start())?;
    fields.serialize_field("end", &range.end())?;
    fields.end()
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct AdapterDescriptor {
    pub id: &'static str,
    pub constructs: &'static [&'static str],
}

#[derive(Debug, Default)]
pub struct AppExtraction {
    pub facts: Vec<AppFact>,
    pub truncated: bool,
}

impl AppExtraction {
    fn limited() -> Self {
        Self {
            truncated: true,
            ..Self::default()
        }
    }
}

pub trait AppAdapter: Sync {
    fn descriptor(&self) -> AdapterDescriptor;
    fn categories(&self) -> &'static [AppCategory];
    fn supports_category(&self, category: &str) -> bool {
        self.categories().iter().any(|c| c.as_str() == category)
    }
    fn supports(&self, path: &str) -> bool;
    fn extract(&self, path: &str, source: &[u8], limits: AppLimits) -> AppExtraction;
}

pub fn adapters() -> &'static [&'static dyn AppAdapter] {
    &[
        &frameworks::AspNetCore,
        &frameworks::PhpWeb,
        &frameworks::Laravel,
        &frameworks::Yii,
        &frameworks::RustWeb,
        &frameworks::ScriptWeb,
        &frameworks::PythonWeb,
        &frameworks::GoWeb,
        &infra::Docker,
        &infra::GithubActions,
    ]
}

pub const UNSUPPORTED: &[&str] = &[
    "EF Core",
    "Laravel model associations (policies, observers, factories, resources, migrations)",
    "Livewire and Inertia components",
    "Spring Boot",
    "Django",
    "React/Next.js",
    "Kubernetes/Helm",
    "Terraform",
    "CI providers other than GitHub Actions",
    "Application constructs outside the published adapter descriptors",
];

struct Emitter {
    id: &'static str,
    source_len: usize,
    /// Overrides the start of the range as the anchor of the next facts.
    anchor: Option<usize>,
    max_facts: usize,
    max_depth: usize,
    deadline: Instant,
    result: AppExtraction,
}

impl Emitter {
    fn new(id: &'static str, source: &[u8], limits: AppLimits) -> Option<Self> {
        if source.len() > limits.max_input_bytes.min(MAX_APP_INPUT_BYTES) {
            return None;
        }
        let defaults = AppLimits::default();
        Some(Self {
            id,
            source_len: source.len(),
            anchor: None,
            max_facts: limits.max_facts.min(defaults.max_facts),
            max_depth: limits.max_depth.min(defaults.max_depth),
            deadline: Instant::now().checked_add(limits.timeout.min(defaults.timeout))?,
            result: AppExtraction::default(),
        })
    }

    fn running(&self) -> bool {
        Instant::now() < self.deadline && self.result.facts.len() < self.max_facts
    }

    fn truncate(&mut self) {
        self.result.truncated = true;
    }

    fn emit(
        &mut self,
        range: Range<usize>,
        category: AppCategory,
        name: &str,
        target: Option<&str>,
        certainty: Certainty,
    ) {
        if !self.running()
            || name.len() > MAX_FACT_TEXT_BYTES
            || target.is_some_and(|value| value.len() > MAX_FACT_TEXT_BYTES)
        {
            self.truncate();
            return;
        }
        if range.end > self.source_len || name.is_empty() && category != AppCategory::Route {
            return;
        }
        if let Ok(byte_range) = ByteRange::new(range.start as u64, range.end as u64) {
            self.result.facts.push(AppFact {
                byte_range,
                anchor: self
                    .anchor
                    .map_or(byte_range.start(), |anchor| anchor as u64),
                adapter_id: self.id,
                category,
                name: name.to_owned(),
                target: target.map(str::to_owned),
                certainty,
                handler: None,
                middleware: Vec::new(),
                group: None,
                php_route: None,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_php_route(
        &mut self,
        range: Range<usize>,
        name: &str,
        target: Option<&str>,
        certainty: Certainty,
        handler: Option<String>,
        middleware: Vec<String>,
        php_route: Option<Box<php_routes::PhpRoute>>,
    ) {
        let (mut handler, mut middleware, mut php_route) = (handler, middleware, php_route);
        let mut clipped = clip_handler(&mut handler) | clip_middleware(&mut middleware);
        if let Some(php_routes::PhpRoute::Laravel {
            relative_string_handler,
            ..
        }) = php_route.as_deref_mut()
        {
            clipped |= clip_handler(relative_string_handler);
        }
        if clipped {
            self.truncate();
        }
        let emitted = self.result.facts.len();
        self.emit(range, AppCategory::Route, name, target, certainty);
        if let Some(fact) = self.result.facts.get_mut(emitted) {
            fact.handler = handler;
            fact.middleware = middleware;
            fact.php_route = php_route;
        }
    }

    /// Emits a route that stays unresolved until the callers of its builder are known.
    fn emit_grouped_route(
        &mut self,
        range: Range<usize>,
        verb: &str,
        group: Box<routes::RouteGroup>,
    ) {
        let emitted = self.result.facts.len();
        self.emit(
            range,
            AppCategory::Route,
            &group.literal,
            Some(verb),
            Certainty::Unresolved,
        );
        if let Some(fact) = self.result.facts.get_mut(emitted) {
            fact.group = Some(group);
        }
    }

    fn finish(mut self) -> AppExtraction {
        if !self.running() {
            self.truncate();
        }
        self.result
    }
}

/// Drops a handler name longer than one fact may hold.
fn clip_handler(handler: &mut Option<String>) -> bool {
    let long = handler
        .as_ref()
        .is_some_and(|name| name.len() > MAX_FACT_TEXT_BYTES);
    if long {
        *handler = None;
    }
    long
}

/// Keeps the leading middleware names that fit in one fact, empty names included.
fn clip_middleware(middleware: &mut Vec<String>) -> bool {
    let mut bytes = 0;
    let kept = middleware
        .iter()
        .take_while(|name| {
            bytes += name.len() + std::mem::size_of::<String>();
            bytes <= MAX_FACT_TEXT_BYTES
        })
        .count();
    let clipped = kept < middleware.len();
    middleware.truncate(kept);
    clipped
}
