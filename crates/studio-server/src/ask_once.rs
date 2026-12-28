use crate::studio_runtime::{
    check_turn, execute_provider_streaming, release_isolated_adapters, StudioAppState, TurnCheck,
    TurnObservation,
};
use crate::turn_access::TurnWriteSession;
use axum::response::Response;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use studio_gateway::live_adapters::TurnAccess;

use studio_gateway::turn_stop::TurnStop;
use studio_seams::TurnReceipt;

static ASKED: AtomicU64 = AtomicU64::new(0);

pub(crate) struct Question<'a> {
    pub(crate) who: &'static str,
    pub(crate) ws_id: &'a str,
    pub(crate) thr_id: &'a str,
    pub(crate) text: String,
    pub(crate) provider: &'a str,
    pub(crate) model_id: &'a str,
    pub(crate) account_slot: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
    pub(crate) limit: Duration,
}

pub(crate) struct Answer {
    pub(crate) text: String,
    pub(crate) label: String,
    pub(crate) receipt: Option<TurnReceipt>,
}

pub(crate) enum NoAnswer {
    Refused(Box<Response>),
    TimedOut,
    Failed(String),
}

// RATIONALE: dropped when the asking request ends early as well, so a closed window does not leave a vendor program running.
struct EndProgram {
    state: Arc<StudioAppState>,
    stop: Arc<TurnStop>,
    tag: String,
    folder: PathBuf,
}

impl Drop for EndProgram {
    fn drop(&mut self) {
        self.stop.stop();
        self.state.questions_open.fetch_sub(1, Ordering::SeqCst);
        let (state, tag, folder) = (
            Arc::clone(&self.state),
            self.tag.clone(),
            self.folder.clone(),
        );
        std::thread::spawn(move || {
            release_isolated_adapters(&state, &tag);
            let _ = std::fs::remove_dir_all(folder);
        });
    }
}

// Security invariant: the model gets the question only. It runs read-only in an empty folder of its own, in a program of its own, and never joins the conversation of the thread.
pub(crate) async fn ask_once(
    state: &Arc<StudioAppState>,
    q: Question<'_>,
) -> Result<Answer, NoAnswer> {
    let ready = check_turn(
        state,
        &TurnCheck {
            ws_id: q.ws_id,
            thr_id: q.thr_id,
            text: &q.text,
            provider: q.provider,
            model_id: q.model_id,
            account_slot: q.account_slot,
            effort: q.effort,
            unattended: false,
            root_task_id: None,
            est_units: 1,
            attachment_ids: &[],
            target_bots: &[],
        },
    )
    .map_err(|resp| NoAnswer::Refused(Box::new(resp)))?;
    let tag = format!("{}-{}", q.who, ASKED.fetch_add(1, Ordering::Relaxed));
    let folder = state.data_dir.join("ask").join(&tag);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).map_err(|e| NoAnswer::Failed(e.to_string()))?;
    state.questions_open.fetch_add(1, Ordering::SeqCst);
    let end = EndProgram {
        state: Arc::clone(state),
        stop: Arc::default(),
        tag: tag.clone(),
        folder: folder.clone(),
    };
    let work = {
        let (state, stop) = (Arc::clone(state), Arc::clone(&end.stop));
        let (ws_id, text, who) = (q.ws_id.to_string(), q.text, q.who);
        tokio::task::spawn_blocking(move || {
            let mut on_activity = |_: &studio_gateway::activity_timeline::ActivityStep| {};
            let mut writes = TurnWriteSession::begin(
                &state,
                (&ws_id, who),
                who,
                who,
                PathBuf::new(),
                TurnAccess::ReadOnly,
                Arc::new(AtomicBool::new(false)),
            );
            let mut observation = TurnObservation {
                isolated_session: true,
                context_usage: None,
                on_activity: &mut on_activity,
                writes: &mut writes,
                cwd_override: Some((folder, tag)),
                images: Vec::new(),
                on_model_call: &|| {},
                stop,
            };
            let (text, _, label, receipt) = execute_provider_streaming(
                &state,
                &ws_id,
                &text,
                &ready.provider,
                &ready.model_id,
                ready.effort,
                ready.resolved_slot.as_ref(),
                &mut |_| {},
                &mut observation,
            );
            Answer {
                text,
                label,
                receipt,
            }
        })
    };
    let done = tokio::time::timeout(q.limit, work).await;
    drop(end);
    match done {
        Err(_) => Err(NoAnswer::TimedOut),
        Ok(Err(e)) => Err(NoAnswer::Failed(e.to_string())),
        Ok(Ok(answer)) => Ok(answer),
    }
}
