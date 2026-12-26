#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use sentinel_plugin::Status;
    use sentinel_plugin_fixture::{FixturePlan, ImportCase, Trace};

    let trace = Trace::default();
    let mut fixture = FixturePlan::synthetic(ImportCase::Supported)?.install(trace.clone())?;
    assert_eq!(fixture.production_tick(), Status::NotReady);
    assert_eq!(fixture.synthetic_tick(1), Status::Ok);
    assert_eq!(fixture.dispatch(1), Status::Ok);
    assert_eq!(fixture.detach(), Status::Ok);
    for event in trace.events() {
        println!("{event:?}");
    }
    println!("synthetic G2: map/bind/in-tree attachment only");
    Ok(())
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("Synthetic map/bind execution requires x86-64 Windows.");
    std::process::exit(2);
}
