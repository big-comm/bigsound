//! What the microphone engine says of the microphone in use: the noise
//! model chosen, the one its filters run and the delay they add, read
//! through the engine as its own `status` and `latency` commands read them.

use super::{printable, Report};
use biglinux_microphone::config::{AppSettings, NoiseModel};
use biglinux_microphone::services::{latency, microphone, reconcile};
use serde_json::json;

/// Check `microphone.in-use`, never a problem: the microphone the engine
/// filters, from `dump` when `pw-dump` answered, and its noise models and
/// estimated latency.
pub(super) fn check_microphone(report: &mut Report, dump: Option<&[serde_json::Value]>) {
    let settings = AppSettings::load();
    let chosen = settings.noise_reduction.model;
    let running = reconcile::status(&settings)["effective_model"]
        .as_u64()
        .and_then(|id| u8::try_from(id).ok())
        .map(NoiseModel::from);
    let name = dump.and_then(microphone::selected_source_name);
    let description = dump.zip(name.as_deref()).and_then(|(dump, name)| {
        dump.iter()
            .map(|object| &object["info"]["props"])
            .find(|props| props["node.name"] == name)
            .and_then(|props| props["node.description"].as_str())
            .map(printable)
    });
    let total = latency::report(&settings, running).total_ms;
    let latency_ms = (total.is_finite() && total >= 0.0).then_some(total);
    let text = format!(
        "microphone in use: {}, noise model chosen {}, running {}, estimated latency {}",
        name.as_deref().map_or_else(|| "none".into(), printable),
        chosen.word(),
        running.map_or("none", NoiseModel::word),
        latency_ms.map_or_else(|| "unknown".into(), |ms| format!("{ms:.1} ms")),
    );
    report.ok(
        "microphone.in-use",
        &text,
        json!({
            "microphone": name,
            "description": description,
            "chosen_model": chosen.word(),
            "model": running.map(NoiseModel::word),
            "latency_ms": latency_ms,
        }),
    );
}
