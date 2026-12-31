//! URL expansion for Laravel resource actions.

use super::{
    MAX_FACT_TEXT_BYTES, ResourceDeclaration, ResourceOptions, RouteModifiers,
    parameters::certain_singular_parameter,
};

const MAX_RESOURCE_SEGMENTS: usize = 16;

pub(super) struct ResourceAction {
    pub(super) action: &'static str,
    pub(super) verbs: &'static [&'static str],
    pub(super) path: String,
    pub(super) known: bool,
}

pub(super) fn build_actions(
    decl: &ResourceDeclaration<'_>,
    modifiers: &RouteModifiers,
    is_singleton: bool,
    api_only: bool,
    filter_unknown: bool,
) -> Option<Vec<ResourceAction>> {
    if decl.resource_name.len() > MAX_FACT_TEXT_BYTES
        || decl.options.parameters_limited
        || modifiers.parameters_limited
    {
        return None;
    }
    let parameter = |segment| resolve_parameter(segment, &decl.options, modifiers);
    let shallow_unknown = decl.options.shallow_unknown || modifiers.shallow_unknown;
    let shallow = modifiers.shallow.or(decl.options.shallow).unwrap_or(false);
    let base_unknown = decl.options.unknown_option
        || modifiers.unknown_resource_modifier
        || modifiers.middleware_unknown
        || filter_unknown;

    let trimmed = decl.resource_name.trim_matches('/');
    let segments: Vec<&str> = trimmed.split('.').take(MAX_RESOURCE_SEGMENTS + 1).collect();
    if segments.len() > MAX_RESOURCE_SEGMENTS {
        return None;
    }
    if trimmed.is_empty() || segments.iter().any(|seg| seg.trim_matches('/').is_empty()) {
        return Some(fallback_actions(is_singleton, api_only, modifiers));
    }

    let mut parent_path = String::new();
    let mut parent_known = !base_unknown && !(modifiers.scoped && segments.len() > 1);
    for &parent_seg in &segments[..segments.len() - 1] {
        let clean = parent_seg.trim_matches('/');
        if let Some(param) = parameter(parent_seg) {
            let segment_len = clean.len() + param.len() + 3;
            if parent_path.len() + usize::from(!parent_path.is_empty()) + segment_len
                >= MAX_FACT_TEXT_BYTES
            {
                return None;
            }
            if !parent_path.is_empty() {
                parent_path.push('/');
            }
            parent_path.push_str(&format!("{clean}/{{{param}}}"));
        } else {
            parent_known = false;
        }
    }
    let leaf = segments[segments.len() - 1].trim_matches('/');
    let collection_len = parent_path.len() + usize::from(!parent_path.is_empty()) + leaf.len();
    if collection_len >= MAX_FACT_TEXT_BYTES {
        return None;
    }
    let collection_base = if parent_path.is_empty() {
        leaf.to_owned()
    } else {
        format!("{parent_path}/{leaf}")
    };

    if is_singleton {
        let known = parent_known
            && !shallow
            && !shallow_unknown
            && !modifiers.member_unresolved
            && !modifiers.scoped;
        let suffix_len = if api_only {
            0
        } else if modifiers.creatable {
            7
        } else {
            5
        };
        return (collection_len + suffix_len < MAX_FACT_TEXT_BYTES)
            .then(|| singleton_action_list(&collection_base, known, api_only, modifiers));
    }

    let is_shallow = shallow && segments.len() > 1;
    let member_prefix = if is_shallow {
        leaf.to_owned()
    } else {
        collection_base.clone()
    };
    let member_base_known = if is_shallow {
        !base_unknown
    } else {
        parent_known
    };
    let leaf_param = parameter(segments[segments.len() - 1]);
    let (item_path, member_known) = match leaf_param {
        Some(param)
            if member_base_known
                && !shallow_unknown
                && !modifiers.member_unresolved
                && !modifiers.scoped =>
        {
            let suffix_len = if api_only { 0 } else { 5 };
            if member_prefix.len() + param.len() + 3 + suffix_len >= MAX_FACT_TEXT_BYTES {
                return None;
            }
            (format!("{member_prefix}/{{{param}}}"), true)
        }
        _ => (String::new(), false),
    };
    if !api_only && collection_len + 7 >= MAX_FACT_TEXT_BYTES {
        return None;
    }
    Some(standard_action_list(
        &collection_base,
        parent_known,
        &item_path,
        member_known,
        api_only,
    ))
}

fn standard_action_list(
    base: &str,
    base_known: bool,
    item: &str,
    item_known: bool,
    api_only: bool,
) -> Vec<ResourceAction> {
    [
        ("index", &["GET"][..], base.to_owned(), base_known),
        ("create", &["GET"][..], format!("{base}/create"), base_known),
        ("store", &["POST"][..], base.to_owned(), base_known),
        ("show", &["GET"][..], item.to_owned(), item_known),
        ("edit", &["GET"][..], format!("{item}/edit"), item_known),
        ("update", &["PUT", "PATCH"][..], item.to_owned(), item_known),
        ("destroy", &["DELETE"][..], item.to_owned(), item_known),
    ]
    .into_iter()
    .filter(|(action, _, _, _)| !(api_only && matches!(*action, "create" | "edit")))
    .map(|(action, verbs, path, known)| ResourceAction {
        action,
        verbs,
        path,
        known,
    })
    .collect()
}

fn singleton_action_list(
    base: &str,
    known: bool,
    api_only: bool,
    modifiers: &RouteModifiers,
) -> Vec<ResourceAction> {
    let mut list = Vec::new();
    if modifiers.creatable {
        if !api_only {
            list.push(ResourceAction {
                action: "create",
                verbs: &["GET"],
                path: format!("{base}/create"),
                known,
            });
        }
        list.push(ResourceAction {
            action: "store",
            verbs: &["POST"],
            path: base.to_owned(),
            known,
        });
    }
    list.push(ResourceAction {
        action: "show",
        verbs: &["GET"],
        path: base.to_owned(),
        known,
    });
    if !api_only {
        list.push(ResourceAction {
            action: "edit",
            verbs: &["GET"],
            path: format!("{base}/edit"),
            known,
        });
    }
    list.push(ResourceAction {
        action: "update",
        verbs: &["PUT", "PATCH"],
        path: base.to_owned(),
        known,
    });
    if modifiers.creatable || modifiers.destroyable {
        list.push(ResourceAction {
            action: "destroy",
            verbs: &["DELETE"],
            path: base.to_owned(),
            known,
        });
    }
    list
}

pub(super) fn fallback_actions(
    is_singleton: bool,
    api_only: bool,
    modifiers: &RouteModifiers,
) -> Vec<ResourceAction> {
    if is_singleton {
        singleton_action_list("", false, api_only, modifiers)
    } else {
        standard_action_list("", false, "", false, api_only)
    }
}

fn resolve_parameter(
    segment: &str,
    options: &ResourceOptions,
    modifiers: &RouteModifiers,
) -> Option<String> {
    if options.parameters_unknown || modifiers.parameters_unknown {
        return None;
    }
    let trimmed = segment.trim_matches('/');
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    for key in [trimmed, base] {
        if let Some(found) = modifiers
            .parameters
            .get(key)
            .or_else(|| options.parameters.get(key))
        {
            return (!found.is_empty()).then(|| found.replace('-', "_"));
        }
    }
    certain_singular_parameter(base)
}
