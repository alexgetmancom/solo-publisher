//! The video area: the video publication card and its controls, the card renderer, the
//! MP4 → metadata → schedule conversation, the source preview and the intake's handoff into it.

mod actions;
mod conversation;
mod ingress;
mod preview;
mod scheduling;
mod state;

use domain::application::conversation_flow::PublicationKind;
use foundation::i18n::{Key, t};

use crate::api::payload::InlineKeyboard;
use crate::callback::{ScreenId, publication_callback};
use crate::registry::{Registry, VideoIntake};

pub use preview::video_preview_card;

pub(super) fn reel_retry_buttons(keyboard: InlineKeyboard, id: i64, origin: &str) -> crate::Result<InlineKeyboard> {
    let kind = PublicationKind::Video;
    Ok(keyboard
        .text(t(Key::VideoReelRetry, &[]), publication_callback(kind, "retry", &[&id, &"instagram_reels", &origin], None)?)
        .row()
        .text(t(Key::VideoReelCopy, &[]), publication_callback(kind, "reel_copy_ask", &[&id], None)?)
        .row())
}

pub fn register(registry: &mut Registry) {
    actions::register(registry);
    registry.renderer(PublicationKind::Video, preview::render_card);
    registry.publication_messages(PublicationKind::Video, conversation::handle_video_conversation_message);
    registry.screen(ScreenId::DeliveryPreviewVideo, preview::delivery_preview_video);
    registry.video_intake(VideoIntake {
        store: ingress::store_intake_video,
        attach: conversation::attach_intake_video,
    });
}
