//! 手动排查用：连续创建引擎，看「旧输出流还没释放」时新引擎是否失败。
//!
//! `App::rebuild_engine` 现在的顺序是「先建新引擎、再替换旧引擎」，所以建新
//! 流的那一刻旧流还活着。这个 probe 把同样的顺序在命令行里跑一遍。
//!
//! ```bash
//! cargo run -p arranger-app --example audio_probe
//! ```

use arranger_audio::{Engine, EngineError, EngineOptions, InstrumentGains};
use arranger_core::project::{Instrument, Project, Track, TrackId};
use arranger_core::time::TimeSignature;

fn main() {
    let ts = TimeSignature::new(4, 4);
    let mut project = Project::new(120.0, ts, 8);
    let mut track = Track::new(TrackId(1), "轨道 1", Instrument::Unloaded);
    track.armed = true;
    project.tracks.push(track);

    let gains = InstrumentGains::new();

    let first = Engine::new(&project, EngineOptions::default(), &gains);
    println!("first            = {}", describe(&first));

    // 关键一步：不 drop first。`rebuild_engine` 里旧引擎活到新引擎建完为止。
    let second = Engine::new(&project, EngineOptions::default(), &gains);
    println!("second(旧流仍在) = {}", describe(&second));

    drop(first);
    let third = Engine::new(&project, EngineOptions::default(), &gains);
    println!("third(无旧流)    = {}", describe(&third));
}

fn describe(result: &Result<Engine, EngineError>) -> String {
    match result {
        Ok(engine) => format!("OK · {:?}", engine.track_statuses()),
        Err(err) => format!("ERR · {err}"),
    }
}
