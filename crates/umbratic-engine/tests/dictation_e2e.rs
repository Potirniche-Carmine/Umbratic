//! A real run of dictation's model, by hand only (`--ignored`): llama.cpp and the model downloaded from where they
//! are published into a scratch data folder, the model's server started through `local`, and a recording written by
//! it. What the scratch folder holds already is not fetched again.
//!
//! UMBRATIC_E2E_ROOT    the scratch `local/` folder
//! UMBRATIC_E2E_WAV     a recording of speech: a WAV file of one channel at 16 kHz
//! UMBRATIC_E2E_SAYS    words the model must write of it, apart by commas, in any case
//! UMBRATIC_E2E_REMOVE  set, dictation is turned off at the end, and nothing of it may be left

use std::path::PathBuf;
use std::time::{Duration, Instant};

use umbratic_engine::local::Local;
use umbratic_engine::model::LocalState;

#[tokio::test]
#[ignore]
async fn dictation_e2e() {
    let root = PathBuf::from(std::env::var("UMBRATIC_E2E_ROOT").expect("UMBRATIC_E2E_ROOT"));
    let wav = std::fs::read(std::env::var("UMBRATIC_E2E_WAV").expect("UMBRATIC_E2E_WAV")).expect("the recording");
    let says = std::env::var("UMBRATIC_E2E_SAYS").unwrap_or_default();
    let local = Local::new(root.clone(), None);
    assert!(local.dictation().supported, "llama.cpp is not published for this computer");

    local.dictation_download().unwrap();
    let mut last = String::new();
    loop {
        let model = local.dictation();
        let now = format!("{:?} {}/{}", model.state, model.done, model.total);
        if now != last {
            println!("download: {now}");
            last = now;
        }
        if model.state != LocalState::Downloading {
            assert_eq!(model.state, LocalState::Ready, "{:?}", model.error);
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(local.dictation_ready());

    // The first recording waits for the server to load the model; the next is written at once.
    let started = Instant::now();
    let first = local.transcribe(&wav).await.unwrap();
    println!("loaded and wrote in {:.1?}: {first}", started.elapsed());
    let started = Instant::now();
    let again = local.transcribe(&wav).await.unwrap();
    println!("wrote again in {:.1?}: {again}", started.elapsed());
    for word in says.split(',').map(str::trim).filter(|word| !word.is_empty()) {
        assert!(again.to_lowercase().contains(&word.to_lowercase()), "{word:?} is not in {again:?}");
    }

    if std::env::var_os("UMBRATIC_E2E_REMOVE").is_some() {
        local.dictation_remove().await;
        assert_eq!(local.dictation().state, LocalState::Absent);
        assert!(!root.join("dictation").exists());
    }
    // As the engine does as it exits.
    umbratic_engine::providers::stop_all();
}
