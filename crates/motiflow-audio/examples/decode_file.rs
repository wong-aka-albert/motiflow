//! 调试用：`cargo run -p motiflow-audio --example decode_file -- in.flac out.wav`
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(source), Some(target)) = (args.get(1), args.get(2)) else {
        eprintln!("用法: decode_file <源> <目标.wav>");
        std::process::exit(2);
    };
    match motiflow_audio::decode::decode_to_pcm24_wav(source.as_ref(), target.as_ref()) {
        Ok(()) => println!("ok"),
        Err(err) => {
            eprintln!("{err:?}");
            std::process::exit(1);
        }
    }
}
