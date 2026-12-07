//! Verified registry policy for maintenance IPC. Caller lists are confirmation only.
//!
//! The authoritative `dataPaths` are **resolved per host platform**: the installed platform's
//! app package may override the app-level `maintenance.dataPaths`
//! (`packages[].dataPaths`, e.g. macOS `~/Library/Application Support/<app>` vs Windows
//! `~/AppData/Local/<app>`). Backing up the other platform's paths copies nothing at all, which
//! silently defeats the safety net. The UI resolves the same list (`state/plan.ts::resolveDataPaths`)
//! and `confirm_backup` refuses any mismatch, so the two sides can never drift apart silently.
//!
//! The manual uninstall steps follow the same platform rule: `maintenance.uninstall.stepsByPlatform`
//! (windows/macos) wins over the shared `maintenance.uninstall.steps` list, mirroring
//! `state/plan.ts::resolveUninstallSteps`. The shared list is one platform's wording, so a macOS host
//! must never be handed a `%LOCALAPPDATA%\...` recipe.

use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

use crate::err::{CoreError, CoreResult};
use crate::registry;

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MaintenancePolicy {
    pub data_paths: Vec<String>,
    pub uninstall: UninstallPolicy,
    #[serde(rename = "risk")]
    _risk: RiskPolicy,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UninstallPolicy {
    pub residual_paths: Vec<String>,
    /// Manual steps for the host platform (after resolution). Registry shape: the shared `steps`
    /// list, overridden by `stepsByPlatform[<platform>]` — see `resolve_steps`.
    pub steps: Vec<String>,
    /// Raw per-platform variants (`stepsByPlatform`): keys are `windows` / `macos` only (schema).
    steps_by_platform: BTreeMap<String, Vec<String>>,
}

impl UninstallPolicy {
    /// Host platform's variants win, otherwise the shared list stays.
    ///
    /// Same rule as `aibox-app/src/state/plan.ts::resolveUninstallSteps`: the app-level `steps` list
    /// is one platform's wording, so a macOS host must not be handed a `%LOCALAPPDATA%\...` recipe.
    /// A key for another platform (or `linux`) simply does not match and the shared list applies.
    fn resolve_steps(&mut self, platform: &str) {
        if let Some(steps) = self.steps_by_platform.remove(platform) {
            self.steps = steps;
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RiskPolicy {
    #[serde(rename = "backupFirst")]
    _backup_first: bool,
}

impl Default for RiskPolicy {
    fn default() -> Self {
        Self {
            _backup_first: true,
        }
    }
}

impl MaintenancePolicy {
    pub fn fetch(app_id: &str) -> CoreResult<Self> {
        registry::validate_id(app_id)?;
        let (doc, source) = registry::fetch_app(app_id, true).map_err(|e| {
            if registry::is_availability_err(&e) {
                CoreError::new("MANAGE_REGISTRY_UNVERIFIED", e.human)
            } else {
                e
            }
        })?;
        Self::from_verified_doc(app_id, &doc, &source)
    }

    fn from_verified_doc(app_id: &str, doc: &Value, source: &str) -> CoreResult<Self> {
        Self::from_verified_doc_for(app_id, doc, source, host_platform())
    }

    fn from_verified_doc_for(
        app_id: &str,
        doc: &Value,
        source: &str,
        platform: &str,
    ) -> CoreResult<Self> {
        registry::validate_id(app_id)?;
        if !registry::is_network_verified_source(source) {
            return Err(CoreError::new(
                "MANAGE_REGISTRY_UNVERIFIED",
                "Maintenance requires a verified network registry",
            ));
        }
        if doc.get("id").and_then(Value::as_str) != Some(app_id) {
            return Err(invalid_policy(
                "Registry app identity does not match the requested app",
            ));
        }
        let mut policy: Self = match doc.get("maintenance") {
            None => Self::default(),
            Some(maintenance) => {
                if !maintenance.is_object()
                    || ["uninstall", "risk"]
                        .iter()
                        .any(|key| maintenance.get(key).is_some_and(|v| !v.is_object()))
                {
                    return Err(invalid_policy("Malformed maintenance policy"));
                }
                serde_json::from_value(maintenance.clone())
                    .map_err(|_| invalid_policy("Malformed maintenance policy"))?
            }
        };
        // Package-level overrides win (same rule as the UI and `config::package_config_target`).
        // An app may have no maintenance block at all and still declare per-platform lists.
        if let Some(data_paths) = package_data_paths(doc, platform)? {
            policy.data_paths = data_paths;
        }
        // Residual lists use the same platform rule, but an **explicit empty list is a real
        // declaration** ("this platform leaves nothing behind"), so it replaces the app-level list.
        // `dataPaths` cannot be empty (a backup scope of nothing is a manifest bug), hence the
        // asymmetry: non-empty wins there, declared wins here.
        if let Some(residual_paths) = package_residual_paths(doc, platform)? {
            policy.uninstall.residual_paths = residual_paths;
        }
        // Manual steps follow the same per-platform rule (schema limits the keys to windows/macos).
        policy.uninstall.resolve_steps(platform);
        for field in [
            &policy.data_paths,
            &policy.uninstall.residual_paths,
            &policy.uninstall.steps,
        ] {
            if field
                .iter()
                .any(|s| s.trim().is_empty() || s.contains('\0'))
            {
                return Err(invalid_policy("Maintenance lists contain invalid entries"));
            }
        }
        Ok(policy)
    }

    pub fn confirm_backup(&self, data_paths: &[String]) -> CoreResult<()> {
        compare(data_paths, &self.data_paths)
    }

    pub fn confirm_remove(
        &self,
        residual_paths: &[String],
        data_paths: &[String],
        steps: &[String],
        backup: Option<bool>,
    ) -> CoreResult<bool> {
        compare(data_paths, &self.data_paths)?;
        compare(residual_paths, &self.uninstall.residual_paths)?;
        compare(steps, &self.uninstall.steps)?;
        if self.data_paths.is_empty()
            && self.uninstall.residual_paths.is_empty()
            && self.uninstall.steps.is_empty()
        {
            return Err(CoreError::new(
                "MANAGE_NO_MANIFEST",
                "The app declares no maintenance actions",
            ));
        }
        // Preserve the IPC default: only an explicit UI choice can opt out.
        Ok(backup.unwrap_or(true))
    }
}

fn invalid_policy(message: &str) -> CoreError {
    CoreError::new("MANAGE_POLICY_INVALID", message)
}

/// Host platform in registry vocabulary (`windows` / `macos` / `linux`).
fn host_platform() -> &'static str {
    std::env::consts::OS
}

/// 本平台包的 `packages[].dataPaths`（按平台覆盖）。
///
/// Rule (mirrored in `aibox-app/src/state/plan.ts::resolveDataPaths`): the first `kind=app`
/// package whose `platforms` contains the host platform and that declares a non-empty list.
/// `None` = no package-level declaration → the app-level `maintenance.dataPaths` stays authoritative.
fn package_data_paths(doc: &Value, platform: &str) -> CoreResult<Option<Vec<String>>> {
    package_paths(doc, platform, "dataPaths", true)
}

/// 本平台包的 `packages[].residualPaths`（按平台覆盖）。
///
/// Rule (mirrored in `aibox-app/src/state/plan.ts::resolveResidualPaths`): the first `kind=app`
/// package shipping on the host platform that **declares** `residualPaths` wins — an explicit empty
/// list included ("this platform leaves nothing behind"). Otherwise the app-level
/// `maintenance.uninstall.residualPaths` stays authoritative.
fn package_residual_paths(doc: &Value, platform: &str) -> CoreResult<Option<Vec<String>>> {
    package_paths(doc, platform, "residualPaths", false)
}

/// Shared per-platform package list reader. `Some(list)` = a package declared `field` for this
/// platform; `None` = nothing declared → app level applies.
/// `require_non_empty` = keep scanning past an empty declaration (`dataPaths` cannot be empty);
/// `false` = an empty declaration is itself the answer (`residualPaths`).
fn package_paths(
    doc: &Value,
    platform: &str,
    field: &str,
    require_non_empty: bool,
) -> CoreResult<Option<Vec<String>>> {
    if !matches!(platform, "windows" | "macos" | "linux") {
        return Ok(None);
    }
    let Some(packages) = doc.get("packages").and_then(Value::as_array) else {
        return Ok(None);
    };
    for pkg in packages {
        if pkg.get("kind").and_then(Value::as_str) != Some("app") {
            continue;
        }
        let on_platform = pkg
            .get("platforms")
            .and_then(Value::as_array)
            .is_some_and(|platforms| platforms.iter().any(|os| os.as_str() == Some(platform)));
        if !on_platform {
            continue;
        }
        let Some(raw) = pkg.get(field) else {
            continue;
        };
        let Some(items) = raw.as_array() else {
            return Err(invalid_policy(&format!("Package {field} must be a list")));
        };
        let mut paths = Vec::with_capacity(items.len());
        for item in items {
            let Some(path) = item.as_str() else {
                return Err(invalid_policy(&format!(
                    "Package {field} entries must be strings"
                )));
            };
            if path.trim().is_empty() || path.contains('\0') {
                return Err(invalid_policy(&format!(
                    "Package {field} contain invalid entries"
                )));
            }
            paths.push(path.to_owned());
        }
        if require_non_empty && paths.is_empty() {
            continue;
        }
        return Ok(Some(paths));
    }
    Ok(None)
}

fn compare(confirmed: &[String], declared: &[String]) -> CoreResult<()> {
    // Exact strings and multiplicity. Order does not change user consent; execution
    // still uses only the authoritative lists, in registry order.
    let sorted = |list: &[String]| {
        let mut copy = list.to_vec();
        copy.sort_unstable();
        copy
    };
    if sorted(confirmed) != sorted(declared) {
        return Err(CoreError::new(
            "MANAGE_POLICY_CHANGED",
            "The confirmed maintenance list does not match the verified registry",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn policy_requires_network_and_matching_app() {
        let doc = json!({"id":"fixture", "maintenance":{"dataPaths":["~/fixture"]}});
        for source in ["cache", "cache-stale", "snapshot", "other"] {
            assert_eq!(
                MaintenancePolicy::from_verified_doc("fixture", &doc, source)
                    .unwrap_err()
                    .code,
                "MANAGE_REGISTRY_UNVERIFIED"
            );
        }
        assert!(MaintenancePolicy::from_verified_doc("fixture", &doc, "raw").is_ok());
        assert!(MaintenancePolicy::from_verified_doc("different", &doc, "raw").is_err());
        assert!(MaintenancePolicy::from_verified_doc("", &doc, "raw").is_err());
    }

    #[test]
    fn malformed_policy_never_becomes_an_empty_or_partial_list() {
        for maintenance in [
            json!(null),
            json!([]),
            json!({"uninstall":[]}),
            json!({"risk":[]}),
            json!({"dataPaths":["~/fixture", 7]}),
            json!({"dataPaths":[" "]}),
            json!({"uninstall":null}),
            json!({"uninstall":{"residualPaths":null}}),
            json!({"uninstall":{"steps":"manual"}}),
            json!({"risk":{"backupFirst":"false"}}),
        ] {
            let doc = json!({"id":"fixture", "maintenance":maintenance});
            assert_eq!(
                MaintenancePolicy::from_verified_doc("fixture", &doc, "raw")
                    .unwrap_err()
                    .code,
                "MANAGE_POLICY_INVALID"
            );
        }
    }

    #[test]
    fn package_data_paths_override_the_app_level_list_per_platform() {
        // Same shape as moneyprinterturbo: one package per platform, different data dirs.
        let doc = json!({"id":"mpt","maintenance":{"dataPaths":["~/AppData/Local/MoneyPrinterTurbo"]},
            "packages":[
                {"id":"mpt-win","kind":"app","platforms":["windows"],
                 "dataPaths":["~/AppData/Local/MoneyPrinterTurbo"]},
                {"id":"mpt-mac","kind":"app","platforms":["macos"],
                 "dataPaths":["~/Library/Application Support/MoneyPrinterTurbo"]}
            ]});
        let mac = MaintenancePolicy::from_verified_doc_for("mpt", &doc, "raw", "macos").unwrap();
        assert_eq!(
            mac.data_paths,
            vec!["~/Library/Application Support/MoneyPrinterTurbo".to_string()]
        );
        let win = MaintenancePolicy::from_verified_doc_for("mpt", &doc, "raw", "windows").unwrap();
        assert_eq!(
            win.data_paths,
            vec!["~/AppData/Local/MoneyPrinterTurbo".to_string()]
        );
        // Confirmation lists must match the resolved policy, not the app-level list.
        assert!(mac
            .confirm_backup(&["~/Library/Application Support/MoneyPrinterTurbo".into()])
            .is_ok());
        assert_eq!(
            mac.confirm_backup(&["~/AppData/Local/MoneyPrinterTurbo".into()])
                .unwrap_err()
                .code,
            "MANAGE_POLICY_CHANGED"
        );
    }

    #[test]
    fn package_data_paths_fall_back_when_no_package_declares_them() {
        let doc = json!({"id":"fixture","maintenance":{"dataPaths":["~/fixture"]},
            "packages":[
                {"id":"fixture-win","kind":"app","platforms":["windows"]},
                {"id":"fixture-mac","kind":"app","platforms":["macos"],"dataPaths":[]},
                {"id":"fixture-mac","kind":"dependency","platforms":["macos"],"dataPaths":["~/nope"]}
            ]});
        let policy = MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "macos").unwrap();
        assert_eq!(policy.data_paths, vec!["~/fixture".to_string()]);
        // Package declarations for another platform never apply.
        let other = json!({"id":"fixture","packages":[
            {"id":"fixture-win","kind":"app","platforms":["windows"],"dataPaths":["~/win-only"]}]});
        assert!(MaintenancePolicy::from_verified_doc_for("fixture", &other, "raw", "macos")
            .unwrap()
            .data_paths
            .is_empty());
    }

    #[test]
    fn malformed_package_data_paths_are_rejected() {
        for packages in [
            json!([{"id":"p","kind":"app","platforms":["macos"],"dataPaths":"~/nope"}]),
            json!([{"id":"p","kind":"app","platforms":["macos"],"dataPaths":["~/ok", 7]}]),
            json!([{"id":"p","kind":"app","platforms":["macos"],"dataPaths":[" "]}]),
        ] {
            let doc = json!({"id":"fixture","maintenance":{"dataPaths":["~/fixture"]},"packages":packages});
            assert_eq!(
                MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "macos")
                    .unwrap_err()
                    .code,
                "MANAGE_POLICY_INVALID"
            );
        }
    }

    #[test]
    fn package_residual_paths_override_the_app_level_list_per_platform() {
        // Same shape as moneyprinterturbo: the app-level list is the Windows one, macOS declares none.
        let doc = json!({"id":"mpt","maintenance":{
            "dataPaths":["~/AppData/Local/MoneyPrinterTurbo"],
            "uninstall":{"residualPaths":["~/AppData/Local/MoneyPrinterTurbo"],"steps":["delete the folder"]}},
            "packages":[
                {"id":"mpt-win","kind":"app","platforms":["windows"],
                 "residualPaths":["~/AppData/Local/MoneyPrinterTurbo"]},
                {"id":"mpt-mac","kind":"app","platforms":["macos"],"residualPaths":[]}
            ]});
        let mac = MaintenancePolicy::from_verified_doc_for("mpt", &doc, "raw", "macos").unwrap();
        // An explicit empty list is a declaration: macOS never inherits the Windows folder.
        assert!(mac.uninstall.residual_paths.is_empty());
        assert!(mac
            .confirm_remove(&[], &["~/AppData/Local/MoneyPrinterTurbo".into()], &["delete the folder".into()], None)
            .is_ok());
        assert_eq!(
            mac.confirm_remove(
                &["~/AppData/Local/MoneyPrinterTurbo".into()],
                &["~/AppData/Local/MoneyPrinterTurbo".into()],
                &["delete the folder".into()],
                None
            )
            .unwrap_err()
            .code,
            "MANAGE_POLICY_CHANGED"
        );
        let win = MaintenancePolicy::from_verified_doc_for("mpt", &doc, "raw", "windows").unwrap();
        assert_eq!(
            win.uninstall.residual_paths,
            vec!["~/AppData/Local/MoneyPrinterTurbo".to_string()]
        );
    }

    #[test]
    fn package_residual_paths_fall_back_to_the_app_level_and_work_without_maintenance() {
        // Not declared on this platform → the app-level list applies.
        let doc = json!({"id":"fixture","maintenance":{
            "uninstall":{"residualPaths":["~/fixture-cache"]}},
            "packages":[
                {"id":"fixture-win","kind":"app","platforms":["windows"],"residualPaths":["~/win-cache"]},
                {"id":"fixture-mac","kind":"app","platforms":["macos"]},
                {"id":"fixture-dep","kind":"dependency","platforms":["macos"],"residualPaths":["~/nope"]}
            ]});
        let policy =
            MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "macos").unwrap();
        assert_eq!(
            policy.uninstall.residual_paths,
            vec!["~/fixture-cache".to_string()]
        );
        // No maintenance block at all: the package list alone is a usable manifest.
        let doc = json!({"id":"fixture","packages":[
            {"id":"fixture-mac","kind":"app","platforms":["macos"],"residualPaths":["~/fixture-cache"]}]});
        let policy =
            MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "macos").unwrap();
        assert_eq!(
            policy.uninstall.residual_paths,
            vec!["~/fixture-cache".to_string()]
        );
        assert!(policy
            .confirm_remove(&["~/fixture-cache".into()], &[], &[], None)
            .unwrap());
        // Unknown host platform → nothing resolves, nothing crashes.
        let policy =
            MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "linux").unwrap();
        assert!(policy.uninstall.residual_paths.is_empty());
    }

    #[test]
    fn steps_by_platform_override_the_shared_list_per_platform() {
        // Same shape as moneyprinterturbo: the shared list is the Windows wording.
        let doc = json!({"id":"mpt","maintenance":{
            "uninstall":{
                "steps":["delete %LOCALAPPDATA%\\MoneyPrinterTurbo"],
                "stepsByPlatform":{
                    "windows":["delete %LOCALAPPDATA%\\MoneyPrinterTurbo"],
                    "macos":["drag /Applications/MoneyPrinterTurbo.app to the Trash"]
                }}},
            "packages":[{"id":"mpt-mac","kind":"app","platforms":["macos"]}]});
        let mac = MaintenancePolicy::from_verified_doc_for("mpt", &doc, "raw", "macos").unwrap();
        assert_eq!(
            mac.uninstall.steps,
            vec!["drag /Applications/MoneyPrinterTurbo.app to the Trash".to_string()]
        );
        // The confirmation list the UI sends must be the resolved one, or removal is refused.
        assert!(mac.uninstall.residual_paths.is_empty());
        assert!(mac
            .confirm_remove(&[], &[], &["drag /Applications/MoneyPrinterTurbo.app to the Trash".into()], None)
            .unwrap());
        assert_eq!(
            mac.confirm_remove(&[], &[], &["delete %LOCALAPPDATA%\\MoneyPrinterTurbo".into()], None)
                .unwrap_err()
                .code,
            "MANAGE_POLICY_CHANGED"
        );
        let win = MaintenancePolicy::from_verified_doc_for("mpt", &doc, "raw", "windows").unwrap();
        assert_eq!(
            win.uninstall.steps,
            vec!["delete %LOCALAPPDATA%\\MoneyPrinterTurbo".to_string()]
        );
    }

    #[test]
    fn steps_fall_back_to_the_shared_list_and_survive_a_missing_shared_list() {
        // No entry for this platform → the shared list applies (linux included).
        let doc = json!({"id":"fixture","maintenance":{"uninstall":{
            "steps":["shared step"],
            "stepsByPlatform":{"macos":["mac step"]}}}});
        let win = MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "windows").unwrap();
        assert_eq!(win.uninstall.steps, vec!["shared step".to_string()]);
        let linux = MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "linux").unwrap();
        assert_eq!(linux.uninstall.steps, vec!["shared step".to_string()]);
        // Only per-platform steps declared (schema allows dropping the shared list): the other
        // platform simply has none — no parse error, no borrowed wording.
        let doc = json!({"id":"fixture","maintenance":{"uninstall":{
            "stepsByPlatform":{"macos":["mac step"]}}}});
        let win = MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "windows").unwrap();
        assert!(win.uninstall.steps.is_empty());
        let mac = MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "macos").unwrap();
        assert_eq!(mac.uninstall.steps, vec!["mac step".to_string()]);
        // Blank entries in the resolved list are still rejected.
        let doc = json!({"id":"fixture","maintenance":{"uninstall":{
            "stepsByPlatform":{"macos":[" "]}}}});
        assert_eq!(
            MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "macos")
                .unwrap_err()
                .code,
            "MANAGE_POLICY_INVALID"
        );
    }

    #[test]
    fn malformed_package_residual_paths_are_rejected() {
        for packages in [
            json!([{"id":"p","kind":"app","platforms":["macos"],"residualPaths":"~/nope"}]),
            json!([{"id":"p","kind":"app","platforms":["macos"],"residualPaths":["~/ok", 7]}]),
            json!([{"id":"p","kind":"app","platforms":["macos"],"residualPaths":[" "]}]),
        ] {
            let doc = json!({"id":"fixture","maintenance":{"uninstall":{"residualPaths":["~/fixture"]}},"packages":packages});
            assert_eq!(
                MaintenancePolicy::from_verified_doc_for("fixture", &doc, "raw", "macos")
                    .unwrap_err()
                    .code,
                "MANAGE_POLICY_INVALID"
            );
        }
    }

    #[test]
    fn compare_every_confirmed_field() {
        let doc = json!({"id":"fixture", "maintenance":{
            "dataPaths":["~/data", "~/second"],
            "uninstall":{"residualPaths":["~/fixture"],"steps":["manual"]}
        }});
        let policy = MaintenancePolicy::from_verified_doc("fixture", &doc, "raw").unwrap();
        let data = ["~/second".into(), "~/data".into()];
        let residual = ["~/fixture".into()];
        let steps = ["manual".into()];
        assert!(policy
            .confirm_remove(&residual, &data, &steps, None)
            .unwrap());
        for (r, d, s) in [
            (&[][..], &data[..], &steps[..]),
            (&residual[..], &data[..1], &steps[..]),
            (&residual[..], &data[..], &[][..]),
        ] {
            assert_eq!(
                policy
                    .confirm_remove(r, d, s, Some(false))
                    .unwrap_err()
                    .code,
                "MANAGE_POLICY_CHANGED"
            );
        }
        assert_eq!(
            policy.confirm_backup(&[]).unwrap_err().code,
            "MANAGE_POLICY_CHANGED"
        );
    }
}
