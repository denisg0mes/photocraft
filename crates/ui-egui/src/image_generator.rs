//! The image generator our build talks to (the image-generator panel's HTTP API): `POST /api/jobs` with a workflow,
//! its parameters and pictures, then `GET /api/jobs/<id>` until it is done, then the results from
//! `/api/assets/<id>/output/<file>`. Generative Expand asks it for variants of a grown frame (`expand-image`, through
//! [`Generator`], which its tests replace); Remove Background for the subject's mask (`subject-mask`) and the Remove
//! tool for a removal (`remove-object-smart`), both through the engine's
//! [`ImageModels`](photocraft_engine::image_models::ImageModels), installed on the app's session by [`install`]. The
//! address is Preferences › Plug-ins › Image Generator Address. The panel has no way to stop a job: a cancel stops
//! waiting and drops what comes back.

use serde_json::Value;

/// The generator's address when Preferences › Plug-ins › Image Generator Address is empty.
pub(crate) const DEFAULT_ADDRESS: &str = "http://127.0.0.1:3002";

/// One request: the part of the image inside the frame, how many pixels the frame reaches past it on each side, the
/// optional description of what to add (`scene` in the workflow; empty continues the surroundings), and the variants
/// to make from `seed` on (`seed`, `seed + 1`, …).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExpandJob {
    pub(crate) source_png: Vec<u8>,
    pub(crate) left: u32,
    pub(crate) top: u32,
    pub(crate) right: u32,
    pub(crate) bottom: u32,
    pub(crate) prompt: String,
    pub(crate) variants: u32,
    pub(crate) seed: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Stage {
    Connecting,
    Uploading,
    Queued,
    Generating,
    Downloading,
}

impl Stage {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Stage::Connecting => "Connecting to the image generator…",
            Stage::Uploading => "Sending the image…",
            Stage::Queued => "Waiting in the generator's queue…",
            Stage::Generating => "Generating…",
            Stage::Downloading => "Receiving the variants…",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Report {
    pub(crate) stage: Stage,
    pub(crate) fraction: Option<f32>,
}

/// Paints the grown frame of an [`ExpandJob`]: returns one encoded picture (PNG) per variant, the whole frame each.
/// Runs on a worker thread; `report` tells the stage, `cancelled` is polled between steps.
pub(crate) trait Generator: Send + Sync {
    fn expand(&self, job: &ExpandJob, report: &dyn Fn(Report), cancelled: &dyn Fn() -> bool) -> Result<Vec<Vec<u8>>, String>;
}

pub(crate) const CANCELLED: &str = "Generation cancelled";

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use http::{GeneratorModels, ImageGenerator};

#[cfg(not(target_arch = "wasm32"))]
mod http {
    use std::time::Duration;

    use photocraft_engine::image_models::ImageModels;
    use serde_json::{Value, json};

    use super::{CANCELLED, DEFAULT_ADDRESS, ExpandJob, Generator, Report, Stage};

    const EXPAND_WORKFLOW: &str = "expand-image";
    const SUBJECT_WORKFLOW: &str = "subject-mask";
    const REMOVE_WORKFLOW: &str = "remove-object-smart";
    const POLL: Duration = Duration::from_millis(400);
    const MAX_REPLY: u64 = 512 * 1024 * 1024;
    const MAX_WAIT: Duration = Duration::from_secs(15 * 60);

    pub(crate) struct ImageGenerator {
        base: String,
        agent: ureq::Agent,
    }

    impl ImageGenerator {
        pub(crate) fn new(address: &str) -> Self {
            let config = ureq::Agent::config_builder()
                .timeout_connect(Some(Duration::from_secs(5)))
                .timeout_global(Some(Duration::from_secs(300)))
                .http_status_as_error(false)
                .build();
            ImageGenerator { base: address.trim().trim_end_matches('/').to_string(), agent: config.into() }
        }

        fn unreachable(&self, error: &ureq::Error) -> String {
            format!("The image generator at {} does not answer ({error}). Start it and check that its GPU computer is on.", self.base)
        }

        fn json(&self, mut response: ureq::http::Response<ureq::Body>) -> Result<Value, String> {
            let status = response.status().as_u16();
            let text = response.body_mut().read_to_string().map_err(|e| self.unreachable(&e))?;
            let value: Value =
                serde_json::from_str(&text).map_err(|_| format!("The image generator at {} answered {status} with something other than JSON", self.base))?;
            if status >= 400 {
                let message = value.get("error").and_then(Value::as_str).unwrap_or("no reason given");
                return Err(format!("The image generator refused the job: {message}"));
            }
            Ok(value)
        }

        fn get(&self, path: &str) -> Result<Value, String> {
            let response = self.agent.get(format!("{}{path}", self.base)).call().map_err(|e| self.unreachable(&e))?;
            self.json(response)
        }

        fn download(&self, path: &str) -> Result<Vec<u8>, String> {
            let mut response = self.agent.get(format!("{}{path}", self.base)).call().map_err(|e| self.unreachable(&e))?;
            if response.status().as_u16() >= 400 {
                return Err(format!("The image generator could not give a variant ({})", response.status()));
            }
            response.body_mut().with_config().limit(MAX_REPLY).read_to_vec().map_err(|e| self.unreachable(&e))
        }

        fn submit(&self, workflow: &str, params: &Value, images: &[(&str, &[u8])]) -> Result<String, String> {
            let params = params.to_string();
            let fields: Vec<(String, String)> = images.iter().map(|(name, _)| (format!("image__{name}"), format!("{name}.png"))).collect();
            let mut parts: Vec<(&str, &[u8], Option<&str>)> = vec![("workflow", workflow.as_bytes(), None), ("params", params.as_bytes(), None)];
            for ((field, file), (_, data)) in fields.iter().zip(images) {
                parts.push((field, data, Some(file)));
            }
            let (content_type, body) = multipart(&parts);
            let response =
                self.agent.post(format!("{}/api/jobs", self.base)).header("Content-Type", content_type).send(&body[..]).map_err(|e| self.unreachable(&e))?;
            let reply = self.json(response)?;
            reply.get("id").and_then(Value::as_str).map(str::to_string).ok_or_else(|| "The image generator accepted the job but gave it no id".to_string())
        }

        /// Runs `workflow` with `params` on `images` (PNGs by the workflow's image parameter, `source` first) and
        /// returns every picture it made, reporting the stage on the way.
        pub(crate) fn run(
            &self,
            workflow: &str,
            params: &Value,
            images: &[(&str, &[u8])],
            report: &dyn Fn(Report),
            cancelled: &dyn Fn() -> bool,
        ) -> Result<Vec<Vec<u8>>, String> {
            report(Report { stage: Stage::Connecting, fraction: None });
            let status = self.get("/api/status")?;
            if status.pointer("/engine/online") == Some(&Value::Bool(false)) {
                return Err(format!("The image generator at {} is running, but its GPU computer is offline.", self.base));
            }
            if cancelled() {
                return Err(CANCELLED.into());
            }
            report(Report { stage: Stage::Uploading, fraction: None });
            let id = self.submit(workflow, params, images)?;
            let started = std::time::Instant::now();
            let outputs = loop {
                if cancelled() {
                    return Err(CANCELLED.into());
                }
                if started.elapsed() > MAX_WAIT {
                    return Err("The image generator took longer than 15 minutes; the job was left to it".into());
                }
                std::thread::sleep(POLL);
                let state = self.get(&format!("/api/jobs/{id}"))?;
                let fraction = state.get("progress").and_then(Value::as_f64).map(|p| (p / 100.0).clamp(0.0, 1.0) as f32);
                match state.get("state").and_then(Value::as_str).unwrap_or("") {
                    "done" => break state.get("outputs").and_then(Value::as_array).cloned().unwrap_or_default(),
                    "error" => {
                        let message = state.get("message").and_then(Value::as_str).unwrap_or("no reason given");
                        return Err(format!("The image generator failed: {message}"));
                    }
                    _ => report(Report { stage: stage_of(&state), fraction }),
                }
            };
            report(Report { stage: Stage::Downloading, fraction: Some(1.0) });
            let urls: Vec<&str> = outputs.iter().filter_map(|o| o.get("url").and_then(Value::as_str)).collect();
            if urls.is_empty() {
                return Err("The image generator finished without a picture".into());
            }
            urls.into_iter().map(|url| self.download(url)).collect()
        }
    }

    pub(crate) fn multipart(parts: &[(&str, &[u8], Option<&str>)]) -> (String, Vec<u8>) {
        let boundary =
            format!("photocraft-{:016x}", parts.iter().map(|(_, data, _)| data.len() as u64).fold(0x9e37_79b9_7f4a_7c15u64, |h, n| h.rotate_left(7) ^ n));
        let mut body = Vec::new();
        for (name, data, filename) in parts {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            match filename {
                Some(file) => body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{file}\"\r\nContent-Type: image/png\r\n\r\n").as_bytes(),
                ),
                None => body.extend_from_slice(format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes()),
            }
            body.extend_from_slice(data);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        (format!("multipart/form-data; boundary={boundary}"), body)
    }

    fn stage_of(job: &Value) -> Stage {
        match job.get("phase").and_then(Value::as_str).unwrap_or("") {
            "queued" => Stage::Queued,
            "connecting" | "uploading" | "preparing" => Stage::Uploading,
            "downloading" => Stage::Downloading,
            _ => Stage::Generating,
        }
    }

    impl Generator for ImageGenerator {
        fn expand(&self, job: &ExpandJob, report: &dyn Fn(Report), cancelled: &dyn Fn() -> bool) -> Result<Vec<Vec<u8>>, String> {
            let params = json!({
                "variants": job.variants, "left": job.left, "top": job.top, "right": job.right, "bottom": job.bottom,
                "scene": job.prompt, "seed": job.seed,
            });
            self.run(EXPAND_WORKFLOW, &params, &[("source", &job.source_png)], report, cancelled)
        }
    }

    /// The image models the engine's commands ask: the generator at the address they give, or [`DEFAULT_ADDRESS`].
    pub(crate) struct GeneratorModels;

    impl GeneratorModels {
        fn one(address: &str, workflow: &str, images: &[(&str, &[u8])], cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
            let address = if address.trim().is_empty() { DEFAULT_ADDRESS } else { address };
            let mut pictures = ImageGenerator::new(address).run(workflow, &json!({}), images, &|_| {}, cancelled)?;
            if pictures.len() != 1 {
                return Err(format!("The image generator sent {} pictures where one was expected", pictures.len()));
            }
            Ok(pictures.remove(0))
        }
    }

    impl ImageModels for GeneratorModels {
        fn subject_mask(&self, address: &str, picture: &[u8], cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
            GeneratorModels::one(address, SUBJECT_WORKFLOW, &[("source", picture)], cancelled)
        }

        fn remove_object(&self, address: &str, picture: &[u8], mask: &[u8], cancelled: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
            GeneratorModels::one(address, REMOVE_WORKFLOW, &[("source", picture), ("mask", mask)], cancelled)
        }
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use http::multipart;

/// Puts the image generator on `app`'s session as its image models, so `layer.removeBackground` and the Remove tool
/// ask it first and fall back to their own methods when it can't answer. The desktop app calls it at start; the
/// browser build has no generator.
pub fn install(app: &mut crate::PhotocraftApp) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.session.image_models = Some(std::sync::Arc::new(GeneratorModels));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = app;
}

/// Whether our build has an image generator to remove with: an address in Preferences › Plug-ins › Image Generator
/// Address (none in the browser build). The Remove tool's Generative AI mode offers Auto and Generative AI on only
/// then; without one it is upstream's bar, where they are greyed and every stroke is the built-in fill.
pub(crate) fn configured(app: &crate::PhotocraftApp) -> bool {
    cfg!(not(target_arch = "wasm32")) && !app.session.prefs().plug_ins.image_generator_address.trim().is_empty()
}

/// `paint.remove`'s `mode` for the Remove tool's Generative AI mode: Auto asks the image generator and falls back to
/// the built-in fill with the reason in the status line, Generative AI on asks it or fails with the reason. Off, or no
/// generator configured, leaves `mode` out, so the stroke is the built-in fill with upstream's params.
pub(crate) fn with_remove_mode(app: &crate::PhotocraftApp, mut params: Value) -> Value {
    use crate::state::GenerativeMode;
    let mode = match app.ui.tool_options.remove_generative.mode {
        GenerativeMode::Auto => "auto",
        GenerativeMode::On => "generative",
        GenerativeMode::Off => return params,
    };
    if configured(app) {
        params["mode"] = Value::from(mode);
    }
    params
}

/// The commands whose end [`job_status`] words.
pub(crate) const ASKING_COMMANDS: [&str; 2] = ["layer.removeBackground", "paint.remove"];

/// The status line after Remove Background or a Remove tool stroke (`result` is the command's reply): that the
/// image generator did it, or that the built-in method ran and why the generator was passed over. `None` when no
/// generator was asked (a session without one, Generative AI off), which leaves the usual status.
pub(crate) fn job_status(command: &str, result: &Value) -> Option<String> {
    let method = result.get("method").and_then(Value::as_str);
    let reason = result.get("generatorError").and_then(Value::as_str);
    match (command, method, reason) {
        ("layer.removeBackground", Some("generator"), _) => Some(tl!("Remove Background: the image generator found the subject").to_string()),
        ("layer.removeBackground", Some("classic"), Some(reason)) => {
            Some(crate::i18n::fmt(tl!("Remove Background used the built-in method: {reason}"), &[("reason", reason)]))
        }
        ("paint.remove", Some("generator"), _) => Some(tl!("Remove: the image generator filled the area").to_string()),
        ("paint.remove", Some("classic"), Some(reason)) => Some(crate::i18n::fmt(tl!("Remove used the built-in fill: {reason}"), &[("reason", reason)])),
        _ => None,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod remove_mode_tests;
