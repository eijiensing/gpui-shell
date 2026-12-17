mod animation;
mod appearance;
mod audio;
mod battery;
mod bluetooth;
mod brightness;
mod clipboard;
mod cli;
mod client;
mod config;
mod easing;
mod glyphs;
mod ipc;
mod island;
mod launcher;
mod network;
mod niri;
mod notifications;
mod peripheral_battery;
mod process;
mod server;
mod status_notifier;
mod sync;
mod theme;

use clap::Parser;

use cli::Cli;

fn main() {
    // Writes `dhat-heap.json` next to the working directory on exit; the file
    // can be opened with the DHAT viewer. Only compiled with the `dhat`
    // feature, so the normal allocator is untouched.
    #[cfg(feature = "dhat")]
    let _dhat = dhat::Profiler::new_heap();

    let cli = Cli::parse();

    match cli.command {
        // With a command we act as a client and hand the request to the server.
        Some(_) => {
            let line: Vec<String> = std::env::args().skip(1).collect();
            client::run(line.join(" "))
        }
        // Without one we are the server.
        None => server::run(),
    }
}
