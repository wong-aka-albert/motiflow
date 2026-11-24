//! 调试用：`cargo run -p motiflow-audio --example mp3_encode_file -- in.wav out.mp3`
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(source), Some(target)) = (args.get(1), args.get(2)) else {
        eprintln!("用法: mp3_encode_file <源.wav> <目标.mp3>");
        std::process::exit(2);
    };
    match motiflow_audio::mp3::encode_wav_to_mp3(source.as_ref(), target.as_ref()) {
        Ok(()) => println!("ok"),
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}
