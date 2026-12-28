use super::{classify_target_and_goal_risk, guard_goal, DesktopActionRisk, GoalGuard, VisualPlan};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;
use studio_glacier::egress_client::sha256_hex;

// Privacy: only this server instance can reuse a previous goal. Never restore it from chat or disk.
#[derive(Default)]
pub(super) struct Continuations(Mutex<BTreeMap<String, LastTurn>>);
impl std::fmt::Debug for Continuations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Continuations(..)")
    }
}
struct LastTurn {
    key: String,
    id: String,
    data: String,
}

impl Continuations {
    pub(super) fn clear(&self) {
        if let Ok(mut rows) = self.0.lock() {
            rows.clear()
        }
    }
    pub(super) fn take(
        &self,
        scope: &str,
        key: &str,
        after: Option<&str>,
    ) -> Result<Option<String>, ()> {
        let mut rows = self.0.lock().map_err(|_| ())?;
        if let Some(id) = after {
            if !rows
                .get(scope)
                .is_some_and(|prev| prev.key == key && prev.id == id)
            {
                return Err(());
            }
        }
        Ok(rows
            .remove(scope)
            .filter(|prev| prev.key == key)
            .map(|prev| prev.data))
    }
    pub(super) fn put(&self, scope: &str, key: &str, id: &str, data: String) -> bool {
        let Ok(mut rows) = self.0.lock() else {
            return false;
        };
        if rows.len() >= 64 && !rows.contains_key(scope) {
            if let Some(k) = rows.keys().next().cloned() {
                rows.remove(&k);
            }
        }
        rows.insert(
            scope.to_owned(),
            LastTurn {
                key: key.to_owned(),
                id: id.to_owned(),
                data,
            },
        );
        true
    }
}

pub(super) fn key(plan: &VisualPlan, epochs: (u64, u64, u64)) -> String {
    let identity = json!([
        plan.dive,
        plan.backend,
        plan.account_slot,
        plan.model_id,
        plan.effort,
        plan.mode,
        plan.desktop_scope,
        plan.web_url,
        epochs
    ]);
    sha256_hex(identity.to_string().as_bytes())
}

pub(super) fn eligible(plan: &VisualPlan, target: &str) -> bool {
    plan.dive.is_some()
        && !plan.needs_saved_scene
        && classify_target_and_goal_risk(target, target, &plan.goal).0 == DesktopActionRisk::Routine
        && matches!(
            guard_goal(target, &plan.goal),
            GoalGuard::Ready {
                needs_saved_scene: false,
                ..
            }
        )
}

// Security invariant: an old observation, instruction, approval or unverified claim can never prove a new task.
pub(super) fn summary(plan: &VisualPlan, payload: &Value) -> Option<String> {
    let audit = &payload["evidence_audit"];
    let result = &payload["result"];
    if audit["ok"] != true
        || audit["finished"] != true
        || audit["unconfirmed_releases"] != 0
        || payload["journal_error"] == true
    {
        return None;
    }
    let steps = audit["verified_steps"].as_u64()?;
    let sent = audit["dispatched_steps"].as_u64()?;
    if steps > sent {
        return None;
    }
    let opened = match crate::operation_log::foreground_receipt(payload) {
        Some(false) => return None,
        Some(true) => true,
        None => false,
    };
    let model = result["confirmed_model"].as_str().unwrap_or_default();
    // A locally verified foreground may be reused before an upstream turn. A mismatched model may never supply context.
    let local_only = opened && model.is_empty() && plan.desktop_scope && plan.web_url.is_none();
    if !local_only && model != plan.model_id {
        return None;
    }
    let state = if payload["ok"] == true
        && result["outcome"]["completed"] == true
        && (steps > 0 || opened)
    {
        "completed"
    } else {
        match payload["error"].as_str()? {
            "refused_done:no_verified_operation_evidence"
            | "refused_done:creation_not_verified"
            | "result_not_verified" => "not_verified",
            "aborted:no_progress_screen_unchanged" | "aborted:wait_streak_exceeded" => {
                "no_progress"
            }
            code if code.starts_with("refused:secure_mask_unverifiable:") => "privacy_check_failed",
            code if code.starts_with("visual_planner_blocked:") => "blocked",
            _ => return None,
        }
    };
    let mut data = json!({"previous_user_goal":plan.goal,"result":state,"verified_steps":steps,"sent_steps":sent});
    if local_only {
        data["previous_user_goal"] = json!("");
    }
    if plan.desktop_scope
        && plan.web_url.is_none()
        && crate::operation_log::valid_window_receipt(&audit["observed_window"])
        && (state == "completed" || state == "not_verified")
    {
        data["front_window"] = audit["observed_window"].clone();
    }
    if state == "completed" && result["display_check"]["matched"] == true {
        if let Some(ref number) = plan.expected_display {
            data["checked_display"] = json!(number);
        }
    }
    let encoded = data.to_string();
    (encoded.len() <= 2048).then_some(encoded)
}
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn plan() -> VisualPlan {
        VisualPlan {
            goal: "检查窗口".into(),
            dive: Some(("p".into(), "h".into())),
            backend: "codex",
            account_slot: None,
            account_label: None,
            model_id: "requested".into(),
            effort: "low".into(),
            mode: "drive_mixed",
            max_rounds: 0,
            max_duration_ms: 0,
            expected_display: None,
            needs_saved_scene: false,
            web_url: None,
            desktop_scope: true,
        }
    }
    #[test]
    fn only_current_receipt_can_continue() {
        let cache = Continuations::default();
        let p = plan();
        let key0 = key(&p, (1, 1, 1));
        for epochs in [(2, 1, 1), (1, 2, 1), (1, 1, 2)] {
            assert_ne!(key0, key(&p, epochs));
        }
        for mut q in [0, 1, 2, 3, 4, 5].map(|n| {
            let mut v = p.clone();
            match n {
                0 => v.account_slot = Some("two".into()),
                1 => v.model_id = "other".into(),
                2 => v.effort = "high".into(),
                3 => v.dive = Some(("p".into(), "j".into())),
                4 => v.dive = Some(("q".into(), "h".into())),
                _ => v.backend = "acp",
            }
            v
        }) {
            assert_ne!(key0, key(&q, (1, 1, 1)));
            q.goal = "上传文件".into();
            assert!(!eligible(&q, "Desktop"));
        }
        assert!(cache.put("s", &key0, "turn", "context".into()));
        assert!(cache.take("s", &key0, Some("old")).is_err());
        assert!(cache.take("other", &key0, Some("turn")).is_err());
        assert_eq!(
            cache.take("s", &key0, Some("turn")).unwrap().as_deref(),
            Some("context")
        );
        assert!(cache.take("s", &key0, Some("turn")).is_err());
        assert!(cache.put("s", &key0, "turn", "context".into()));
        cache.clear();
        assert!(cache.take("s", &key0, Some("turn")).is_err());
    }
    #[test]
    fn only_audited_results_no_raw_output_or_stops() {
        let p = plan();
        let mut r = json!({"ok":true,"result":{"confirmed_model":"requested","outcome":{"completed":true,"completion_summary":"unsafe","reviewed_result":"unsafe"}},"evidence_audit":{"ok":true,"finished":true,"unconfirmed_releases":0,"verified_steps":1,"dispatched_steps":2}});
        let h = summary(&p, &r).unwrap();
        assert!(h.contains("检查窗口") && h.contains("completed") && !h.contains("unsafe"));
        r["ok"] = json!(false);
        r["error"] = json!("refused:secure_mask_unverifiable:ax_timeout");
        assert!(summary(&p, &r).unwrap().contains("privacy_check_failed"));
        for code in [
            "aborted:emergency_stop_active",
            "aborted:double_escape",
            "hyperdive_halted",
            "evidence_inconsistent",
            "desktop_task_running",
            "",
        ] {
            r["error"] = json!(code);
            assert!(summary(&p, &r).is_none());
        }
        r["error"] = json!("aborted:no_progress_screen_unchanged");
        r["evidence_audit"]["finished"] = json!(false);
        assert!(summary(&p, &r).is_none());
    }
}

#[cfg(test)]
mod k387_local_affinity {
    use super::*;
    #[test]
    fn k387_only_bound_open_can_preserve_affinity_without_a_model_answer() {
        let p = super::tests::plan();
        let mut r = json!({"ok":true,"result":{"confirmed_model":"","outcome":{"completed":true,"stop_reason":"foreground_verified","actions_dispatched":0,"actions_verified":0}},"evidence_audit":{"ok":true,"finished":true,"unconfirmed_releases":0,"verified_steps":0,"dispatched_steps":0,"foreground_verified":true,"frames":1,"observed_window":{"application":"com.apple.Notes","pid":91,"start_time_us":9,"window_id":21}}});
        let data: Value = serde_json::from_str(&summary(&p, &r).unwrap()).unwrap();
        assert_eq!(data["previous_user_goal"], "");
        assert_eq!(data["front_window"]["window_id"], 21);
        for app in [" ", "Notes", "com.apple.Notes "] {
            let mut invalid = r.clone();
            invalid["evidence_audit"]["observed_window"]["application"] = json!(app);
            assert!(summary(&p, &invalid).is_none());
        }
        let mut invalid = r.clone();
        invalid["evidence_audit"]["frames"] = json!(0);
        assert!(summary(&p, &invalid).is_none());
        r["result"]["confirmed_model"] = json!("other");
        assert!(summary(&p, &r).is_none());
        r["result"]["confirmed_model"] = json!("");
        r["evidence_audit"]["foreground_verified"] = json!(false);
        assert!(summary(&p, &r).is_none());
    }
}
