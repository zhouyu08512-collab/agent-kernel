use std::future::{poll_fn, Future};
use std::pin::pin;

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::Response;
use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::task::block_in_place;

// CONCURRENCY: many handlers wait for a lock or for SQLite on the thread that runs them. Without this, as many stuck requests as there are processor cores would stop the whole server, and an emergency stop could not even be received. Here a thread that gets stuck hands its other work to a fresh one first.
pub(crate) async fn keep(request: Request, next: Next) -> Response {
    let mut work = pin!(next.run(request));
    let can_hand_over = Handle::current().runtime_flavor() == RuntimeFlavor::MultiThread;
    poll_fn(|cx| {
        if can_hand_over {
            block_in_place(|| work.as_mut().poll(cx))
        } else {
            work.as_mut().poll(cx)
        }
    })
    .await
}
