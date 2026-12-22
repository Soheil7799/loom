//! The settings as threads off the core's see them (the unit tests keep a thread's own).

#[test]
fn every_thread_sees_the_settings() {
    let set = loom_core::settings::Settings { claude_telemetry_off: true, strict_sandbox: true, ..Default::default() };
    loom_core::settings::adopt(set.clone());
    assert_eq!(std::thread::spawn(loom_core::settings::get).join().unwrap(), set);
}
