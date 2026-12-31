use super::{AdapterDescriptor, AppAdapter, AppCategory, AppExtraction, AppLimits, Emitter};
use rhumbly_core::Certainty;
use std::ops::Range;

mod dockerfile;
mod yaml;

pub(super) struct Docker;
pub(super) struct GithubActions;

const DOCKER: AdapterDescriptor = AdapterDescriptor {
    id: "rhumbly.infra.docker/1",
    constructs: &[
        "Dockerfile FROM literal image, EXPOSE literal ports, ENTRYPOINT/CMD literal executable",
        "Compose block services, literal image/build context, short and long ports, depends_on sequences and mappings",
    ],
};

const ACTIONS: AdapterDescriptor = AdapterDescriptor {
    id: "rhumbly.infra.github_actions/1",
    constructs: &[
        "Workflow on scalar, sequence or block mapping; block jobs, needs and literal uses at job or step scope",
    ],
};

impl AppAdapter for Docker {
    fn descriptor(&self) -> AdapterDescriptor {
        DOCKER
    }

    fn categories(&self) -> &'static [super::AppCategory] {
        use super::AppCategory::*;
        &[ContainerImage, Dependency, Port, Service]
    }

    fn supports(&self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or_default();
        !GithubActions.supports(path)
            && (name.starts_with("Dockerfile")
                || (name.starts_with("docker-compose") || name.starts_with("compose"))
                    && is_yaml(name))
    }

    fn extract(&self, path: &str, source: &[u8], limits: AppLimits) -> AppExtraction {
        if !self.supports(path) {
            return AppExtraction::default();
        }
        extract(DOCKER.id, source, limits, |source, output| {
            if path
                .rsplit('/')
                .next()
                .is_some_and(|name| name.starts_with("Dockerfile"))
            {
                dockerfile::scan(source, output);
            } else {
                yaml::scan(source, output, compose);
            }
        })
    }
}

impl AppAdapter for GithubActions {
    fn descriptor(&self) -> AdapterDescriptor {
        ACTIONS
    }

    fn categories(&self) -> &'static [super::AppCategory] {
        use super::AppCategory::*;
        &[CiAction, CiJob, CiTrigger, Dependency]
    }

    fn supports(&self, path: &str) -> bool {
        path.strip_prefix(".github/workflows/")
            .is_some_and(|name| !name.contains('/') && is_yaml(name))
    }

    fn extract(&self, path: &str, source: &[u8], limits: AppLimits) -> AppExtraction {
        if !self.supports(path) {
            return AppExtraction::default();
        }
        extract(ACTIONS.id, source, limits, |source, output| {
            yaml::scan(source, output, actions);
        })
    }
}

fn is_yaml(name: &str) -> bool {
    name.ends_with(".yml") || name.ends_with(".yaml")
}

fn extract(
    id: &'static str,
    source: &[u8],
    limits: AppLimits,
    scan: impl FnOnce(&str, &mut Emitter),
) -> AppExtraction {
    let Some(mut output) = Emitter::new(id, source, limits) else {
        return AppExtraction::limited();
    };
    if let Ok(source) = std::str::from_utf8(source) {
        scan(source, &mut output);
    } else {
        output.truncate();
    }
    output.finish()
}

fn explicit(
    output: &mut Emitter,
    range: Range<usize>,
    category: AppCategory,
    name: &str,
    target: Option<&str>,
) {
    output.emit(range, category, name, target, Certainty::Explicit);
}

fn compose(path: &[&str], value: &str, range: Range<usize>, output: &mut Emitter) {
    use AppCategory::*;
    match path {
        ["services", service] if yaml::identifier(service) => {
            explicit(output, range, Service, service, None);
        }
        ["services", service, "image"] => {
            if let Some(image) = yaml::literal(value).filter(|image| dockerfile::image(image)) {
                explicit(output, range, ContainerImage, image, Some(service));
            }
        }
        ["services", service, "build"] | ["services", service, "build", "context"] => {
            if let Some(context) = yaml::literal(value) {
                explicit(output, range, Service, service, Some(context));
            }
        }
        ["services", service, "ports" | "depends_on", ""]
        | ["services", service, "ports" | "depends_on"] => {
            let key = path[2];
            for item in yaml::items(value) {
                if !output.running() {
                    break;
                }
                if key == "ports" && dockerfile::port(item) {
                    explicit(output, range.clone(), Port, item, Some(service));
                } else if key == "depends_on" && yaml::identifier(item) {
                    explicit(output, range.clone(), Dependency, service, Some(item));
                }
            }
        }
        ["services", service, "ports", "", "target" | "published"] => {
            if let Some(port) = yaml::literal(value).filter(|port| dockerfile::port(port)) {
                explicit(output, range, Port, port, Some(service));
            }
        }
        ["services", service, "depends_on", dependency] if yaml::identifier(dependency) => {
            explicit(output, range, Dependency, service, Some(dependency));
        }
        _ => {}
    }
}

fn actions(path: &[&str], value: &str, range: Range<usize>, output: &mut Emitter) {
    use AppCategory::*;
    match path {
        ["on"] | ["on", ""] => {
            for trigger in yaml::items(value).filter(|item| yaml::identifier(item)) {
                if !output.running() {
                    break;
                }
                explicit(output, range.clone(), CiTrigger, trigger, None);
            }
        }
        ["on", trigger] if yaml::identifier(trigger) => {
            explicit(output, range, CiTrigger, trigger, None);
        }
        ["jobs", job] if yaml::identifier(job) => {
            explicit(output, range, CiJob, job, None);
        }
        ["jobs", job, "needs"] | ["jobs", job, "needs", ""] => {
            for dependency in yaml::items(value).filter(|item| yaml::identifier(item)) {
                if !output.running() {
                    break;
                }
                explicit(output, range.clone(), Dependency, job, Some(dependency));
            }
        }
        ["jobs", _, "uses"] | ["jobs", _, "steps", "", "uses"] => {
            if let Some(reference) = yaml::literal(value).filter(|text| {
                text.contains('/')
                    && text
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"/._-@:+".contains(&byte))
            }) {
                explicit(output, range, CiAction, reference, None);
            }
        }
        _ => {}
    }
}
