//! Translates one picture per line of JSON on stdin, and answers each with a line on stdout that starts
//! with `donmai:` (the libraries may print lines of their own). Ends when stdin closes, so it never
//! outlives Donmai Library. Models are Koharu's own local ones only: no request can name another.
use anyhow::{Context as _, Result, bail};
use futures::StreamExt as _;
use koharu_llm::{Size, rig::completion::Effort};
use koharu_ml::{hayai_ocr::HayaiOcr, koharu_layout_highres::KoharuLayoutHighres, lama::Lama, yuzumarker_font_detection::YuzuMarkerFontDetection};
use koharu_pipeline::{Event, Outcome, Pipeline, PipelineConfig, Request, Stage, Target};
use koharu_renderer::{Renderer, RendererConfig};
use koharu_scene::{Content, Edit, Hash, Meta, Op, PageId, Session};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::BufRead, path::PathBuf, sync::Arc, time::Duration};

#[derive(Deserialize)]
struct Job {
    /// A PNG, JPEG or WebP file.
    input: PathBuf,
    /// Where the finished page is written, as PNG.
    output: PathBuf,
    /// fast, balanced or accurate.
    level: String,
    /// A BCP 47 tag.
    target: String,
    /// Translate sound effects too.
    sfx: bool,
    /// Only say whether the page has Japanese text.
    detect: bool,
}

#[tokio::main]
async fn main() {
    // Koharu reports through tracing, which goes nowhere without this. Stderr is the app's log file.
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).with_ansi(false).init();
    tracing::info!("donmai-translator {} started", env!("CARGO_PKG_VERSION"));
    // Every download, whether asked for or begun by a page, is told to the app.
    let mut transfers = koharu_runtime::transfers();
    tokio::spawn(async move {
        while let Some(transfer) = transfers.next().await {
            let failed = match &transfer.state {
                koharu_runtime::State::Failed(why) => Some(why.clone()),
                _ => None,
            };
            let finished = matches!(transfer.state, koharu_runtime::State::Finished);
            println!("donmai:{}", json!({ "progress": {
                "id": transfer.id, "name": transfer.name, "completed": transfer.completed,
                "total": transfer.total, "finished": finished, "failed": failed,
            } }));
        }
    });
    let (send, mut lines) = tokio::sync::mpsc::unbounded_channel();
    // Read on a thread of its own: a closed pipe must end the process in the middle of a job too.
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if send.send(line).is_err() { break; }
        }
        std::process::exit(0);
    });
    let mut pipeline = None;
    while let Some(line) = lines.recv().await {
        let answer = match handle(&mut pipeline, &line).await {
            Ok(answer) => answer,
            Err(error) => {
                tracing::error!("job failed: {error:?}");
                json!({ "ok": false, "error": format!("{error:#}") })
            }
        };
        println!("donmai:{answer}");
    }
}

/// A level's translation model, whether it sees the page, and how long it thinks.
fn model(level: &str) -> Result<(&'static str, bool, Option<&'static str>)> {
    Ok(match level {
        "fast" => ("koharu/index-translate-2b", false, None),
        "balanced" => ("koharu/index-translate-9b", false, None),
        "accurate" => ("koharu/gemma4-12b-it", true, Some("low")),
        other => bail!("there is no level {other}"),
    })
}

fn config(job: &Job) -> Result<PipelineConfig> {
    let (model, vision, reasoning) = model(&job.level)?;
    let mut config = PipelineConfig::default();
    config.translator.model = model.to_owned();
    config.translator.target = serde_json::from_value(Value::String(job.target.clone()))?;
    config.translator.vision = vision;
    config.translator.reasoning = reasoning
        .map(|level| serde_json::from_value::<Effort>(Value::String(level.to_owned())))
        .transpose()?
        .map(Into::into);
    config.detector.onomatopoeia = job.sfx;
    Ok(config)
}

/// Fetches what a level needs by loading each model once, one at a time so that memory holds them.
async fn download(level: &str) -> Result<()> {
    let (reference, images, _) = model(level)?;
    // The stages' models are the pipeline's defaults, which `config` leaves as they are.
    tracing::info!("preparing the GPU runtime");
    let device = koharu_runtime::device().await?;
    tracing::info!("text detector");
    KoharuLayoutHighres::load(device).await.context("the text detector")?;
    if PipelineConfig::default().detector.style {
        tracing::info!("font detector");
        YuzuMarkerFontDetection::load(device).await.context("the font detector")?;
    }
    tracing::info!("text reader");
    HayaiOcr::load(device).await.context("the text reader")?;
    tracing::info!("inpainter");
    Lama::load(device).await.context("the inpainter")?;
    tracing::info!("translation model {reference}");
    // A small context: this only has to show that the model loads.
    koharu_llm::connect(reference, Size { sequences: 1, context: 4096, images }).await.context("the translation model")?;
    Ok(())
}

/// The answer to one job. A page with no kana is not translated.
async fn handle(pipeline: &mut Option<Pipeline>, line: &str) -> Result<Value> {
    let request: Value = serde_json::from_str(line)?;
    if let Some(level) = request["download"].as_str() {
        // Loaded models give up their memory first.
        *pipeline = None;
        download(level).await?;
        return Ok(json!({ "ok": true }));
    }
    let job: Job = serde_json::from_value(request)?;
    tracing::info!("page: level {}, into {}", job.level, job.target);
    let config = config(&job)?;
    let pipeline = match pipeline {
        Some(pipeline) => {
            // A model switched away from leaves memory.
            pipeline.set_config(config);
            pipeline
        }
        None => pipeline.insert(Pipeline::new(config)),
    };
    let dir = job.output.parent().context("the output has no folder")?;
    let bytes = std::fs::read(&job.input)?;
    let mut meta = Meta::default();
    for (kernel, faces) in RendererConfig::default().styles {
        meta.styles.insert(kernel, faces.into_iter().collect());
    }
    let mut session = Session::create(&dir.join("page.khr"), meta)?;
    let background = Some(Hash::of(&bytes));
    session.apply(Edit {
        label: "Import".to_owned(),
        ops: vec![
            Op::AddFile { bytes },
            Op::AddPage { id: None, index: 0, size: None, background, region: None, name: None },
        ],
    })?;
    let project = session.project();
    let page = project.pages().next().context("the picture was not taken")?.id;
    let id = project.id();
    drop(project);
    let session = Arc::new(Mutex::new(session));
    let result = if job.detect {
        detect(pipeline, &session, page).await.map(|found| json!({ "ok": true, "japanese": found }))
    } else {
        translate(pipeline, &session, page, &job).await.map(|done| json!({ "ok": true, "translated": done }))
    };
    pipeline.close(id);
    result
}

/// Reads the page's text, and says whether any of it is Japanese.
async fn detect(pipeline: &Pipeline, session: &Arc<Mutex<Session>>, page: PageId) -> Result<bool> {
    tracing::info!("detecting and reading");
    run(pipeline, session, page, [Stage::Detect, Stage::Recognize]).await.context("detecting and reading")?;
    japanese(&session.lock(), page)
}

/// Whether the page was translated.
async fn translate(pipeline: &Pipeline, session: &Arc<Mutex<Session>>, page: PageId, job: &Job) -> Result<bool> {
    if !detect(pipeline, session, page).await? { return Ok(false); }
    tracing::info!("inpainting and translating");
    run(pipeline, session, page, [Stage::Inpaint, Stage::Translate]).await.context("inpainting and translating")?;
    let session = session.lock();
    tracing::info!("drawing");
    let rendered = Renderer::new().render(&session, page).context("drawing")?.rasterize().context("drawing")?;
    rendered.image.save(&job.output)?;
    Ok(true)
}

fn japanese(session: &Session, page: PageId) -> Result<bool> {
    let kana = |c: char| matches!(c, '\u{3041}'..='\u{309f}' | '\u{30a1}'..='\u{30fa}' | '\u{ff66}'..='\u{ff9d}');
    let project = session.project();
    Ok(project.layers_of(page)?.into_iter().any(|layer| match &layer.content {
        Content::Block(block) => block.source.content.text().chars().any(kana),
        _ => false,
    }))
}

/// Runs two stages on the page and waits for the end. A stage that fails is an error.
async fn run(pipeline: &Pipeline, session: &Arc<Mutex<Session>>, page: PageId, stages: [Stage; 2]) -> Result<()> {
    let request = Request { target: Target::Pages(vec![page]), stages: stages.into_iter().collect(), config: None };
    let run = pipeline.run(Arc::clone(session), request)?;
    loop {
        let events = pipeline.history(run, Duration::from_secs(30)).await?;
        let mut ended = None;
        for event in &events {
            match event {
                Event::Failed { reason, .. } => bail!("{reason}"),
                Event::Ended { outcome, .. } => ended = Some(outcome),
                _ => {}
            }
        }
        match ended {
            Some(Outcome::Done) => return Ok(()),
            Some(Outcome::Failed { reason, .. }) => bail!("{reason}"),
            Some(Outcome::Stopped) => bail!("the run was stopped"),
            None => {}
        }
    }
}
