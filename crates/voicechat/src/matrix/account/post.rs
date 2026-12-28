//! Posting into a room: the line a decoder wrote, and the clip it was heard on.

use std::time::Duration;

use matrix_sdk::attachment::{AttachmentConfig, AttachmentInfo, BaseAudioInfo};
use matrix_sdk::ruma::events::room::message::{RoomMessageEventContent, TextMessageEventContent};
use matrix_sdk::ruma::{OwnedTransactionId, TransactionId, UInt};
use matrix_sdk::{Client, Room};
use tokio::sync::{mpsc, oneshot, watch};

use super::{Status, enter, find, ready_client};
use crate::{Post, PostClip};

/// How long a post waits for the account to sign in before it is handed back unsent.
const READY_WAIT: Duration = Duration::from_secs(60);
const CLOSED: &str = "account closed";

/// Sends `post` once the account is ready, and answers whether it went.
pub(super) async fn run(
    status: watch::Receiver<Status>,
    alive: mpsc::Sender<()>,
    room: String,
    post: Post,
    answer: oneshot::Sender<Result<(), String>>,
) {
    let sent = tokio::select! {
        sent = ready_and_send(status, &room, &post) => sent,
        () = alive.closed() => Err(CLOSED.to_owned()),
    };
    let _ = answer.send(sent);
}

async fn ready_and_send(
    mut status: watch::Receiver<Status>,
    room: &str,
    post: &Post,
) -> Result<(), String> {
    let client = tokio::time::timeout(READY_WAIT, ready_client(&mut status))
        .await
        .map_err(|_| "account still signing in".to_owned())??;
    send(&client, room, post).await
}

/// Posts into the room, joining it or taking its invite first.
async fn send(client: &Client, room: &str, post: &Post) -> Result<(), String> {
    let id = find(client, room).await?;
    let joined = enter(client, &id, room).await?;
    match &post.clip {
        Some(clip) => send_clip(&joined, post, clip).await,
        None => joined
            .send(line(post))
            .with_transaction_id(once(post))
            .await
            .map(|_| ())
            .map_err(|error| error.to_string()),
    }
}

/// The clip as audio with the line as its caption, so one message carries both.
async fn send_clip(room: &Room, post: &Post, clip: &PostClip) -> Result<(), String> {
    let info = AttachmentInfo::Audio(BaseAudioInfo {
        duration: clip.duration,
        size: UInt::try_from(clip.wav.len() as u64).ok(),
        waveform: None,
    });
    let config = AttachmentConfig::new()
        .info(info)
        .caption(Some(caption(post)))
        .txn_id(once(post));
    room.send_attachment(clip.filename.clone(), &wav(), clip.wav.clone(), config)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// The key that makes a repeat of this post the same post, a fresh one where it carries none.
fn once(post: &Post) -> OwnedTransactionId {
    match &post.once {
        Some(key) => OwnedTransactionId::from(key.as_str()),
        None => TransactionId::new(),
    }
}

/// WAV, which every chat client plays.
fn wav() -> mime::Mime {
    "audio/wav"
        .parse()
        .unwrap_or(mime::APPLICATION_OCTET_STREAM)
}

fn line(post: &Post) -> RoomMessageEventContent {
    match &post.html {
        Some(html) => RoomMessageEventContent::text_html(post.body.clone(), html.clone()),
        None => RoomMessageEventContent::text_plain(post.body.clone()),
    }
}

fn caption(post: &Post) -> TextMessageEventContent {
    match &post.html {
        Some(html) => TextMessageEventContent::html(post.body.clone(), html.clone()),
        None => TextMessageEventContent::plain(post.body.clone()),
    }
}
