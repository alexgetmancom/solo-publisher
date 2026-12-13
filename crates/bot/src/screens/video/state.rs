//! The video conversation's state and the screens it asks with:
//! every path that advances the wizard -- a typed message
//! or a tapped control -- ends on [`video_step_effects`] with the step the
//! transition produced, so no caller decides which question comes next.

use content::Locale;
use domain::application::conversation_flow::{PublicationKind, accept_flow, back_flow};
use domain::application::ports::{ConversationSessionKind, JsonObject};
use domain::publishing::schedule::VideoScheduleDay;
use domain::publishing::video_types::{VideoTarget, is_trial_reel};
use domain::studio::video_fsm::{VIDEO_FLOW, VideoWizardStep, first_video_metadata_step, is_video_wizard_step};
use foundation::errors::StudioError;
use foundation::i18n::{Key, t};
use foundation::time::{Zone, format_zoned_clock, format_zoned_day_month, format_zoned_locale_string, manual_schedule_example};
use jiff::Timestamp;
use serde_json::{Map, Value};

use crate::api::payload::{InlineKeyboard, Payload};
use crate::callback::{ScreenId, publication_callback, screen_callback};
use crate::context::Ctx;
use crate::dialog_ui::{DialogButton, append_cancel_button, append_confirmation_row, prompt_effect};
use crate::effects::{CardRef, Effect};
use crate::publication::scheduling::{
    SCHEDULE_SLOT_PRESETS, ScheduleAxis, ScheduleButton, ScheduleConfirmation, ScheduleEngine,
    schedule_confirmation_effects, schedule_time_keyboard,
};
use crate::publication::{advance_flow, delivery_previews};
use crate::screens::intake::connected_video_targets;
use crate::session::{ConversationState, ConversationStateInput};

type Effects = crate::Result<Vec<Effect>>;

/// `VideoConversationState`: the conversation row with its step known to be
/// one of the flow's and the platforms it schedules.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct VideoState {
    pub draft_id: Option<i64>,
    pub step: String,
    pub selected: Vec<VideoTarget>,
    pub data: JsonObject,
    pub control_message_id: Option<i64>,
    pub revision: i64,
}

/// `VideoConversationInput`: what a save writes; `revision`, when given, must
/// still be the stored one.
pub(super) struct VideoStateInput {
    pub draft_id: Option<i64>,
    pub step: String,
    pub selected: Vec<VideoTarget>,
    pub data: JsonObject,
    pub control_message_id: Option<i64>,
    pub revision: Option<i64>,
}

impl VideoState {
    /// The same session, saved again as it is (`{ ...session, … }`).
    pub(super) fn input(&self) -> VideoStateInput {
        VideoStateInput {
            draft_id: self.draft_id,
            step: self.step.clone(),
            selected: self.selected.clone(),
            data: self.data.clone(),
            control_message_id: self.control_message_id,
            revision: Some(self.revision),
        }
    }

    fn conversation(&self) -> ConversationState {
        ConversationState {
            kind: ConversationSessionKind::Video,
            draft_id: self.draft_id,
            step: self.step.clone(),
            data: self.data.clone(),
            control_message_id: self.control_message_id,
            revision: self.revision,
        }
    }

    pub(super) fn single_edit(&self) -> bool {
        self.data.get("is_single_edit") == Some(&Value::Bool(true))
    }

    pub(super) fn locale(&self) -> Locale {
        if self.data.get("videoLocale").and_then(Value::as_str) == Some("en") {
            Locale::En
        } else {
            Locale::Ru
        }
    }

    /// `{ ...session.data, selectedTargets: session.selected }`: what the flow
    /// reads its transitions from.
    pub(super) fn flow_data(&self) -> JsonObject {
        with_selected(&self.data, &self.selected)
    }
}

fn target_names(targets: &[VideoTarget]) -> Value {
    Value::Array(targets.iter().map(|target| target.as_str().into()).collect())
}

fn with_selected(data: &JsonObject, selected: &[VideoTarget]) -> JsonObject {
    let mut data = data.clone();
    data.insert("selectedTargets".into(), target_names(selected));
    data
}

/// `{ selectedTargets }` alone, which is all a step's `back` reads.
fn selection(selected: &[VideoTarget]) -> JsonObject {
    with_selected(&Map::new(), selected)
}

/// `parseVideoStep`.
pub(super) fn is_video_step(value: &str) -> bool {
    VIDEO_FLOW.steps.iter().any(|step| step.name == value)
}

pub(super) fn require_video_target(value: &str) -> crate::Result<VideoTarget> {
    VideoTarget::parse(value).ok_or_else(|| StudioError::new("err.unknown-platform").into())
}

/// `parseSelectedTargets`: an array of distinct known targets.
fn parse_selected_targets(value: &Value) -> Option<Vec<VideoTarget>> {
    let Value::Array(values) = value else {
        return None;
    };
    let targets: Vec<VideoTarget> = values
        .iter()
        .map(|value| value.as_str().and_then(VideoTarget::parse))
        .collect::<Option<_>>()?;
    let distinct = targets
        .iter()
        .enumerate()
        .all(|(index, target)| !targets[..index].contains(target));
    distinct.then_some(targets)
}

/// `getVideoState`: a row whose step or selection no longer parses is retired.
pub(super) fn get_video_state(ctx: &Ctx, actor_id: i64) -> crate::Result<Option<VideoState>> {
    let Some(state) = ctx.sessions().get(actor_id, ConversationSessionKind::Video)? else {
        return Ok(None);
    };
    if !is_video_step(&state.step) {
        clear_video_state(ctx, actor_id)?;
        return Ok(None);
    }
    let selected = match state.data.get("selectedTargets") {
        None => Some(Vec::new()),
        Some(value) => parse_selected_targets(value),
    };
    let Some(selected) = selected else {
        clear_video_state(ctx, actor_id)?;
        return Ok(None);
    };
    Ok(Some(VideoState {
        draft_id: state.draft_id,
        step: state.step,
        selected,
        data: state.data,
        control_message_id: state.control_message_id,
        revision: state.revision,
    }))
}

/// `saveVideoState`.
pub(super) fn save_video_state(ctx: &Ctx, actor_id: i64, input: VideoStateInput) -> domain::Result<VideoState> {
    let data = with_selected(&input.data, &input.selected);
    let saved = ctx.sessions().save(
        actor_id,
        &ConversationStateInput {
            kind: ConversationSessionKind::Video,
            draft_id: input.draft_id,
            step: input.step.clone(),
            data,
            control_message_id: input.control_message_id,
            revision: input.revision,
        },
    )?;
    Ok(VideoState {
        draft_id: saved.draft_id,
        step: input.step,
        selected: input.selected,
        data: saved.data,
        control_message_id: saved.control_message_id,
        revision: saved.revision,
    })
}

pub(super) fn clear_video_state(ctx: &Ctx, actor_id: i64) -> crate::Result<()> {
    Ok(ctx.sessions().clear(actor_id, ConversationSessionKind::Video)?)
}

/// What a transition adds to the data once it knows the step it leads to.
pub(super) type Decorate<'a> = &'a dyn Fn(JsonObject, &str) -> crate::Result<JsonObject>;

/// `advancePublicationFlow` over the video flow: the step accepts `input`,
/// the dialog moves to the step it names and consumes one session revision.
pub(super) fn advance(
    ctx: &Ctx,
    actor_id: i64,
    session: &VideoState,
    input: Value,
    data: JsonObject,
    error_code: &str,
    decorate: Option<Decorate>,
) -> crate::Result<VideoState> {
    let transition = accept_flow(&VIDEO_FLOW, &session.step, input, data)?;
    let Some((next, data)) = transition.and_then(|transition| transition.next.map(|next| (next, transition.data)))
    else {
        return Err(StudioError::new(error_code).into());
    };
    let data = match decorate {
        Some(decorate) => decorate(data, next)?,
        None => data,
    };
    let saved = advance_flow(ctx, actor_id, &session.conversation(), Some(next), data, error_code)?;
    Ok(VideoState {
        draft_id: saved.draft_id,
        step: saved.step,
        selected: session.selected.clone(),
        data: saved.data,
        control_message_id: saved.control_message_id,
        revision: saved.revision,
    })
}

/// `mm:ss`, the one way a clip's length is written to the operator.
pub(super) fn video_duration_label(seconds: f64) -> String {
    format!(
        "{:0>2}:{:0>2}",
        (seconds / 60.0).floor(),
        seconds % 60.0
    )
}

pub(super) fn video_target_label(target: &str) -> String {
    VideoTarget::parse(target).map_or_else(|| target.to_owned(), |target| target.label().to_owned())
}

pub(super) struct TimeSettings {
    pub label: String,
    pub zone: Zone,
}

pub(super) fn time_settings(ctx: &Ctx, actor_id: i64) -> crate::Result<TimeSettings> {
    let config = ctx.services().settings.time_config(actor_id)?;
    let zone = Zone::parse(&config.timezone)
        .ok_or_else(|| crate::error(format!("Invalid time zone specified: {}", config.timezone)))?;
    Ok(TimeSettings {
        label: config.timezone_label,
        zone,
    })
}

/// `videoStepEffects`: whatever the flow's current step asks the operator for.
pub(super) fn video_step_effects(ctx: &Ctx, actor_id: i64, session: &VideoState) -> Effects {
    let time = time_settings(ctx, actor_id)?;
    let example = || manual_schedule_example(&time.zone, ctx.now());
    if let Some(step) = VideoWizardStep::parse(&session.step) {
        return metadata_prompt_effects(step, session);
    }
    match session.step.as_str() {
        "review" => {
            let draft_id = session.draft_id.ok_or_else(|| StudioError::new("err.video-missing"))?;
            let mut text = t(Key::VideoReady, &[]);
            let mut keyboard = InlineKeyboard::new();
            let instagram = VideoTarget::InstagramReels;
            let mut revision = None;
            if session.selected.contains(&instagram) {
                let video = ctx.services().videos.get(actor_id, draft_id)?;
                if let Some(row) = video.targets.iter().find(|row| row.target == instagram.as_str())
                    && domain::channels::channel_for_video(ctx.db(), instagram, &video.draft.locale)?
                        .is_some_and(|channel| channel.connection.provider == "zernio")
                {
                    revision = Some(session.revision);
                    text.push_str("\n\n📸 *Instagram Reels*");
                    let trial = is_trial_reel(&row.metadata_json);
                    for (mode, label, active) in [("regular", Key::VideoIgRegular, !trial), ("trial", Key::VideoIgTrial, trial)] {
                        let mark = if active { "🔘" } else { "⚪" };
                        keyboard = keyboard.text(
                            format!("{mark} {}", t(label, &[])),
                            video_callback("ig_mode", &[&draft_id, &mode], revision)?,
                        );
                    }
                    keyboard = keyboard.row();
                }
            }
            if session.selected.contains(&VideoTarget::TikTok) {
                let consent = t(Key::VideoTiktokPublishNow, &[]);
                text = if revision.is_some() {
                    format!("{consent}\n\n{text}")
                } else {
                    format!("{text}\n\n{consent}")
                };
            }
            let keyboard = keyboard
                .text(t(Key::VideoPublishNowBtn, &[]), video_callback("publish_now", &[&draft_id], revision)?)
                .row()
                .text(t(Key::PostScheduleBtn, &[]), video_callback("schedule", &[&draft_id], revision)?)
                .row();
            Ok(video_control_effects(
                session,
                text,
                append_cancel_button(keyboard, &cancel_dialog_callback()?, Some(session.revision)),
            ))
        }
        "schedule_common" => video_time_effects(
            ctx, actor_id, &time, session,
            t(
                Key::VideoEnterDatetime,
                &[("timezone", &time.label), ("example", &example())],
            ),
        ),
        "schedule_target" => {
            // The step schedules one of the targets the operator picked, so a
            // target outside the selection means the session drifted from its
            // buttons.
            let target = session
                .data
                .get("target")
                .and_then(Value::as_str)
                .and_then(VideoTarget::parse)
                .filter(|target| session.selected.contains(target))
                .ok_or_else(|| StudioError::new("err.video-restart"))?;
            video_time_effects(
                ctx, actor_id, &time, session,
                t(
                    Key::VideoScheduleTargetPrompt,
                    &[
                        ("target", &target.label()),
                        ("timezone", &time.label),
                        ("example", &example()),
                    ],
                ),
            )
        }
        "targets" => video_targets_effects(ctx, session),
        "script" if !session.single_edit() => {
            let revision = Some(session.revision);
            let keyboard = InlineKeyboard::new()
                .text(t(Key::VideoSkip, &[]), video_callback("script_skip", &[], revision)?)
                .text(t(Key::VideoChooseTargetsButton, &[]), video_callback("targets", &[], revision)?)
                .row();
            Ok(vec![Effect::screen(
                t(Key::VideoEditScriptPrompt, &[]),
                Payload::new().reply_markup(append_cancel_button(keyboard, &cancel_dialog_callback()?, revision)),
            )])
        }
        _ => Err(StudioError::new("err.video-restart").into()),
    }
}

fn video_callback(action: &str, args: &[&dyn std::fmt::Display], revision: Option<i64>) -> crate::Result<String> {
    Ok(publication_callback(PublicationKind::Video, action, args, revision)?)
}

fn cancel_dialog_callback() -> crate::Result<String> {
    video_callback("cancel_dialog", &[], None)
}

fn video_targets_effects(ctx: &Ctx, session: &VideoState) -> Effects {
    let mut keyboard = InlineKeyboard::new();
    let revision = Some(session.revision);
    for target in connected_video_targets(ctx, session.locale())? {
        let mark = if session.selected.contains(&target) { "✅" } else { "⬜" };
        keyboard = keyboard.text(
            format!("{mark} {}", target.label()),
            video_callback("target_toggle", &[&target.as_str()], revision)?,
        ).row();
    }
    keyboard = keyboard.text(t(Key::VideoContinue, &[]), video_callback("targets_done", &[], revision)?);
    Ok(vec![Effect::screen(t(Key::VideoChoosePlatforms, &[]), Payload::new().reply_markup(keyboard))])
}

/// `videoErrorEffects`: an unusable value is answered with the same question,
/// carrying the same controls -- the flow's Back among them. Steps that are
/// not a question of the flow's own (the upload, the rename from the card, a
/// field edited on its own) keep the plain prompt: their way back is the
/// cancel that returns to the card.
pub(super) fn video_error_effects(ctx: &Ctx, actor_id: i64, session: &VideoState, message: &str) -> Effects {
    let rerenders = !session.single_edit()
        && (is_video_wizard_step(&session.step)
            || matches!(session.step.as_str(), "script" | "schedule_common" | "schedule_target"));
    if !rerenders {
        return Ok(vec![prompt_effect(ctx, PublicationKind::Video, message, true)?]);
    }
    let mut effects = video_step_effects(ctx, actor_id, session)?;
    match effects.first_mut() {
        Some(Effect::Screen { text, .. }) => *text = format!("{message}\n\n{text}"),
        _ => return Err(StudioError::new("err.video-restart").into()),
    }
    Ok(effects)
}

pub(super) fn resume_video_metadata(ctx: &Ctx, actor_id: i64, session: &VideoState) -> Effects {
    let saved = save_video_state(
        ctx,
        actor_id,
        VideoStateInput {
            step: first_video_metadata_step(&session.selected).as_str().into(),
            ..session.input()
        },
    )?;
    video_step_effects(ctx, actor_id, &saved)
}

fn metadata_prompt_effects(step: VideoWizardStep, session: &VideoState) -> Effects {
    let revision = Some(session.revision);
    let mut keyboard = InlineKeyboard::new();
    if step == VideoWizardStep::YoutubeGameUrl {
        keyboard = keyboard.text(t(Key::VideoSkip, &[]), video_callback("game_skip", &[], revision)?);
    }
    if back_flow(&VIDEO_FLOW, step.as_str(), &selection(&session.selected)).is_some() {
        keyboard = keyboard.text(t(Key::CommonBack, &[]), video_callback("meta_back", &[], revision)?);
    }
    let keyboard = append_cancel_button(keyboard, &cancel_dialog_callback()?, revision);
    let prompt = match step {
        VideoWizardStep::YoutubeTitle => Key::VideoPromptYtTitle,
        VideoWizardStep::YoutubeDescription => Key::VideoPromptYtDescription,
        VideoWizardStep::YoutubeGameUrl => Key::VideoPromptYtGameUrl,
        VideoWizardStep::YoutubeTags => Key::VideoPromptYtTags,
        VideoWizardStep::InstagramCaption if session.selected.contains(&VideoTarget::TikTok) => {
            Key::VideoPromptSharedCaption
        }
        VideoWizardStep::InstagramCaption => Key::VideoPromptIgCaption,
        VideoWizardStep::TiktokCaption => Key::VideoPromptTiktokCaption,
    };
    Ok(vec![Effect::screen(
        t(prompt, &[]),
        Payload::new().reply_markup(keyboard),
    )])
}

/// `videoControlEffects`: a control screen, bound as the draft's card once
/// there is a draft.
fn video_control_effects(session: &VideoState, text: String, keyboard: InlineKeyboard) -> Vec<Effect> {
    vec![Effect::Screen {
        text,
        options: Payload::new().markdown().reply_markup(keyboard),
        card: session.draft_id.map(|draft_id| CardRef::Video { draft_id }),
    }]
}

fn target_keys(targets: &[VideoTarget]) -> Vec<&'static str> {
    targets.iter().map(|target| target.as_str()).collect()
}

fn video_time_effects(ctx: &Ctx, actor_id: i64, time: &TimeSettings, session: &VideoState, text: String) -> Effects {
    let draft_id = session.draft_id.ok_or_else(|| StudioError::new("err.video-missing"))?;
    let suggested = ctx.services().videos.suggested_slots(actor_id, draft_id)?;
    let choices: Vec<_> = suggested.iter().map(|(kind, at)| {
        let key = match kind {
            VideoScheduleDay::Weekday => Key::VideoTypicalWeekday,
            VideoScheduleDay::Weekend => Key::VideoTypicalWeekend,
        };
        let label = t(key, &[("day", &format_zoned_day_month(*at, &time.zone)), ("clock", &format_zoned_clock(*at, &time.zone))]);
        (at.as_second().to_string(), label)
    }).collect();
    let values: Vec<&str> = choices.iter().map(|(value, _)| value.as_str()).collect();
    let keys = target_keys(&session.selected);
    let engine = ScheduleEngine {
        kind: PublicationKind::Video,
        publication_id: draft_id,
        axis_keys: &keys,
        slot_values: if values.is_empty() { &SCHEDULE_SLOT_PRESETS } else { &values },
    };
    let axis = ScheduleAxis {
        values: engine.slot_values,
        label: &|value| choices.iter().find(|(choice, _)| choice == value).map_or_else(|| value.to_owned(), |(_, label)| label.clone()),
        callback: &|clock| engine.axis_callback(clock),
    };
    let keyboard = schedule_time_keyboard(
        &axis,
        Some(session.revision),
        if session.step == "schedule_common" && session.selected.len() > 1 {
            Some(ScheduleButton {
                label: t(Key::VideoDifferentTime, &[]),
                callback: video_callback("individual", &[&draft_id], None)?,
            })
        } else {
            None
        },
        ScheduleButton {
            label: t(Key::VideoEnterTimeBtn, &[]),
            callback: engine.manual_callback(None)?,
        },
        ScheduleButton {
            label: t(Key::CommonCancel, &[]),
            callback: cancel_dialog_callback()?,
        },
    )?;
    Ok(video_control_effects(session, text, keyboard))
}

/// `videoScheduleConfirmationEffects`: the per-target summary with its
/// confirm/back keyboard, for a session already on `schedule_confirm`. Shared
/// because the schedule is completed from slot buttons and from a typed date,
/// and both must land on the identical confirmation.
pub(super) fn video_schedule_confirmation_effects(
    ctx: &Ctx,
    actor_id: i64,
    session: &VideoState,
    schedule: &[(VideoTarget, Timestamp)],
) -> Effects {
    let draft_id = session
        .draft_id
        .filter(|id| *id != 0)
        .ok_or_else(|| StudioError::new("err.video-missing"))?;
    let services = ctx.services();
    let videos = &services.videos;
    let time = time_settings(ctx, actor_id)?;
    let entries: Vec<(String, Timestamp)> = session
        .selected
        .iter()
        .filter_map(|target| {
            schedule
                .iter()
                .find(|(key, _)| key == target)
                .map(|(_, at)| (target.as_str().to_owned(), *at))
        })
        .collect();
    let keys = target_keys(&session.selected);
    let engine = ScheduleEngine {
        kind: PublicationKind::Video,
        publication_id: draft_id,
        axis_keys: &keys,
        slot_values: &[],
    };
    // The clip itself is not in the previews -- it is the same file for every
    // platform -- so the one button that shows it sits beside the confirmation.
    let keyboard = InlineKeyboard::new()
        .text(
            t(Key::VideoShowSource, &[]),
            screen_callback(ScreenId::DeliveryPreviewVideo, &[&draft_id])?,
        )
        .row();
    let (confirm_label, back_label) = (t(Key::CommonConfirm, &[]), t(Key::CommonBack, &[]));
    let (confirm, back) = (
        engine.confirm_callback()?,
        video_callback("schedule", &[&draft_id], None)?,
    );
    let keyboard = append_confirmation_row(
        keyboard,
        DialogButton {
            label: &confirm_label,
            callback: &confirm,
        },
        DialogButton {
            label: &back_label,
            callback: &back,
        },
        Some(session.revision),
    );
    let format_value = |value: Timestamp| format!("{} {}", format_zoned_locale_string(value, &time.zone), time.label);
    let projections = videos.preview(actor_id, draft_id)?.delivery.projections;
    let consent = schedule.iter().any(|(target, _)| *target == VideoTarget::TikTok)
        .then(|| t(Key::VideoTiktokPublicConsent, &[]));
    Ok(schedule_confirmation_effects(ScheduleConfirmation {
        kind: PublicationKind::Video,
        publication_id: draft_id,
        intro: consent,
        title: t(Key::CommonConfirmSchedule, &[]),
        title_prefix: "🎬",
        entries,
        label: &video_target_label,
        format_value: &format_value,
        keyboard,
        effects: vec![delivery_previews::effect(projections)],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_as_minutes_and_seconds() {
        assert_eq!(video_duration_label(95.0), "01:35");
        assert_eq!(video_duration_label(5.0), "00:05");
        assert_eq!(video_duration_label(600.0), "10:00");
    }

    #[test]
    fn a_selection_is_distinct_known_targets() {
        assert_eq!(
            parse_selected_targets(&serde_json::json!(["youtube_shorts"])),
            Some(vec![VideoTarget::YoutubeShorts])
        );
        assert_eq!(
            parse_selected_targets(&serde_json::json!(["youtube_shorts", "youtube_shorts"])),
            None
        );
        assert_eq!(parse_selected_targets(&serde_json::json!(["tiktok"])), Some(vec![VideoTarget::TikTok]));
        assert_eq!(parse_selected_targets(&serde_json::json!("youtube_shorts")), None);
    }
}
