//! An application and helper built only from packaged crates scan, load and render the routing
//! fixture in each format.
use std::path::PathBuf;

use plughost::{Chain, Events, Layout, RenderOptions, Scanner, SpawnOptions, TailPolicy, render};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let helper = PathBuf::from(args.next().unwrap());
    let fixtures = PathBuf::from(args.next().unwrap());
    let cache = PathBuf::from(args.next().unwrap());
    for extension in ["vst3", "clap"] {
        let bundle = fixtures.join(format!("plughost-test-routing.{extension}"));
        let scanned = Scanner::new(&helper, &cache).retry(&bundle)?;
        let plugins = scanned.plugins();
        let [(reference, _)] = plugins.as_slice() else {
            panic!("packaged scanner did not find the routing fixture");
        };
        let mut chain = Chain::spawn(
            &helper,
            &[reference.clone().into()],
            &SpawnOptions::default(),
        )?;
        let config = chain.main_bus_config(48_000.0, 64, Layout::Stereo, &[Layout::Stereo])?;
        chain.prepare_audio(&config)?;
        let input = [0.5f32; 64];
        render(
            &mut chain,
            &[&input, &input],
            input.len(),
            &Events::new(),
            &RenderOptions::new(TailPolicy::Reported, 0.0),
        )?;
    }
    Ok(())
}
