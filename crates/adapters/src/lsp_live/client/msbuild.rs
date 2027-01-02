//! Private MSBuild intermediate folder (`obj/`) for C# / Roslyn language servers.
//!
//! `csharp-ls` and Roslyn-based MSBuild hosts run design-time restore into each project's
//! intermediate directory (`project.assets.json`, `*.nuget.g.props`), which can overwrite files
//! during a concurrent build (`NETSDK1064`). Pointing `DirectoryBuildPropsPath` to a private
//! wrapper redirects default intermediate paths into a per-server temporary folder while loading
//! any user `Directory.Build.props` first.

use crate::lsp_live::LspLiveError;
use rhumbly_core::simplified;
use std::{ffi::OsString, fs, process::Command};
use tempfile::TempDir;

const DEFAULT_PROPS: &str = "\
<Project>
  <PropertyGroup>
    <_RhumblyUserProps>$([MSBuild]::GetDirectoryNameOfFileAbove('$(MSBuildProjectDirectory)', 'Directory.Build.props'))</_RhumblyUserProps>
  </PropertyGroup>
  <Import Project=\"$(_RhumblyUserProps)/Directory.Build.props\" Condition=\"'$(_RhumblyUserProps)' != ''\" />
  <PropertyGroup Condition=\"'$(BaseIntermediateOutputPath)' == '' and '$(MSBuildProjectExtensionsPath)' == ''\">
    <BaseIntermediateOutputPath>$(RHUMBLY_MSBUILD_OBJ)/$(MSBuildProjectName)-$([MSBuild]::StableStringHash('$(MSBuildProjectFullPath)').ToString('x8'))/</BaseIntermediateOutputPath>
    <DefaultItemExcludes>$(DefaultItemExcludes);obj/**</DefaultItemExcludes>
  </PropertyGroup>
</Project>
";

const ENV_OVERRIDE_PROPS: &str = "\
<Project>
  <Import Project=\"$(RHUMBLY_USER_PROPS)\" Condition=\"Exists('$(RHUMBLY_USER_PROPS)')\" />
  <PropertyGroup Condition=\"'$(BaseIntermediateOutputPath)' == '' and '$(MSBuildProjectExtensionsPath)' == ''\">
    <BaseIntermediateOutputPath>$(RHUMBLY_MSBUILD_OBJ)/$(MSBuildProjectName)-$([MSBuild]::StableStringHash('$(MSBuildProjectFullPath)').ToString('x8'))/</BaseIntermediateOutputPath>
    <DefaultItemExcludes>$(DefaultItemExcludes);obj/**</DefaultItemExcludes>
  </PropertyGroup>
</Project>
";

/// Whether a lowercased executable stem is a C# / Roslyn server that evaluates MSBuild projects.
pub(super) fn is_server(stem: &str) -> bool {
    matches!(
        stem,
        "csharp-ls"
            | "omnisharp"
            | "microsoft.codeanalysis"
            | "microsoft.codeanalysis.languageserver"
            | "roslyn-language-server"
    )
}

/// Creates a private temporary folder with a wrapper `Directory.Build.props` and `obj/` directory,
/// configuring `cmd` so MSBuild redirects default intermediate output for the server's lifetime.
pub(super) fn use_private_obj(cmd: &mut Command) -> Result<TempDir, LspLiveError> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("rhumbly-msbuild-");
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let dir = builder.tempdir()?;

    let existing: Vec<(OsString, Option<OsString>)> = cmd
        .get_envs()
        .filter(|(name, _)| {
            name.to_str()
                .is_some_and(|key| key.eq_ignore_ascii_case("DirectoryBuildPropsPath"))
        })
        .map(|(name, value)| {
            (
                name.to_os_string(),
                value.map(std::ffi::OsStr::to_os_string),
            )
        })
        .collect();
    let mut user_props = None;
    for (key, value) in existing {
        cmd.env_remove(&key);
        if let Some(val) = value.filter(|v| !v.is_empty()) {
            user_props = Some(val);
        }
    }

    let props_path = dir.path().join("Directory.Build.props");
    let obj_dir = dir.path().join("obj");
    fs::create_dir(&obj_dir)?;
    let contents = if let Some(user_path) = user_props {
        cmd.env("RHUMBLY_USER_PROPS", user_path);
        ENV_OVERRIDE_PROPS
    } else {
        cmd.env_remove("RHUMBLY_USER_PROPS");
        DEFAULT_PROPS
    };
    fs::write(&props_path, contents)?;
    cmd.env("DirectoryBuildPropsPath", simplified(&props_path));
    cmd.env("RHUMBLY_MSBUILD_OBJ", simplified(&obj_dir));
    Ok(dir)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn env_val<'a>(cmd: &'a Command, key: &str) -> Option<&'a OsStr> {
        cmd.get_envs()
            .find_map(|(name, value)| (name == OsStr::new(key)).then_some(value).flatten())
    }

    #[test]
    fn redirects_obj_and_searches_for_user_props_by_default() {
        let mut cmd = Command::new("csharp-ls");
        let guard = use_private_obj(&mut cmd).expect("create private obj");
        let props = guard.path().join("Directory.Build.props");
        let obj = guard.path().join("obj");
        assert_eq!(
            env_val(&cmd, "DirectoryBuildPropsPath"),
            Some(simplified(&props).as_os_str())
        );
        assert_eq!(
            env_val(&cmd, "RHUMBLY_MSBUILD_OBJ"),
            Some(simplified(&obj).as_os_str())
        );
        assert_eq!(env_val(&cmd, "RHUMBLY_USER_PROPS"), None);
        assert!(obj.is_dir());
        let xml = fs::read_to_string(&props).expect("read props");
        assert_eq!(xml, DEFAULT_PROPS);
    }

    #[test]
    fn preserves_existing_directory_build_props_env_without_writing_paths_to_xml() {
        let mut cmd = Command::new("csharp-ls");
        let tricky = "/opt/r&d/<custom>/\"o'hara\"/Custom.Build.props";
        cmd.env("directorybuildpropspath", tricky);
        let guard = use_private_obj(&mut cmd).expect("create private obj");
        let props = guard.path().join("Directory.Build.props");
        assert_eq!(
            env_val(&cmd, "DirectoryBuildPropsPath"),
            Some(simplified(&props).as_os_str())
        );
        assert_eq!(env_val(&cmd, "directorybuildpropspath"), None);
        assert_eq!(
            env_val(&cmd, "RHUMBLY_USER_PROPS"),
            Some(OsStr::new(tricky))
        );
        let xml = fs::read_to_string(&props).expect("read props");
        assert_eq!(xml, ENV_OVERRIDE_PROPS);
        assert!(!xml.contains("GetDirectoryNameOfFileAbove"));
        assert!(!xml.contains("o'hara"));
    }

    #[test]
    fn empty_directory_build_props_env_still_searches_upward() {
        let mut cmd = Command::new("csharp-ls");
        cmd.env("DirectoryBuildPropsPath", "");
        let guard = use_private_obj(&mut cmd).expect("create private obj");
        let xml = fs::read_to_string(guard.path().join("Directory.Build.props")).expect("read");
        assert_eq!(xml, DEFAULT_PROPS);
        assert_eq!(env_val(&cmd, "RHUMBLY_USER_PROPS"), None);
    }

    #[test]
    fn recognizes_csharp_ls_and_roslyn_msbuild_servers() {
        for name in [
            "csharp-ls",
            "omnisharp",
            "microsoft.codeanalysis",
            "microsoft.codeanalysis.languageserver",
            "roslyn-language-server",
        ] {
            assert!(is_server(name), "expected {name} to match");
        }
        assert!(!is_server("rust-analyzer"));
        assert!(!is_server("intelephense"));
    }
}
