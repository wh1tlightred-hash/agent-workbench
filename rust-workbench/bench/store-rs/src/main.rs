use agent_workbench::store::{Revision, Store};
use serde_json::{Value, json};
use std::{
    env,
    error::Error,
    fs,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

fn main() -> Result<(), Box<dyn Error>> {
    let fixture = env::args()
        .nth(1)
        .ok_or("usage: awb-store-bench <generated-fixture.json>")?;
    let mut p: Value = serde_json::from_slice(&fs::read(fixture)?)?;
    let n = p["team"]["members"]
        .as_array()
        .ok_or("missing members")?
        .len();
    if !(n == 8 || n == 64)
        || p["goals"][0]["jobs"]
            .as_array()
            .ok_or("missing jobs")?
            .len()
            != n + 1
    {
        return Err("invalid fixture".into());
    }
    let temp = env::temp_dir().join(format!(
        "awb-rs-store-bench-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    fs::create_dir(&temp)?;
    let path = temp.join("bench.sqlite");
    let result = (|| -> Result<Value, Box<dyn Error>> {
        let (warmup, samples) = (5, 30);
        let (mut writes, mut loads) = (Vec::new(), Vec::new());
        {
            let mut st = Store::open(&path)?;
            let mut revision = Revision::default();
            for i in 0..warmup + samples {
                p["goals"][0]["jobs"][0]["attempt"] = json!(i + 1);
                let now = Instant::now();
                revision = st.save_at(revision, &p)?;
                let ms = now.elapsed().as_secs_f64() * 1000.;
                if i >= warmup {
                    writes.push(ms);
                }
            }
        }
        for i in 0..warmup + samples {
            let now = Instant::now();
            let st = Store::open(&path)?;
            let loaded: Value = st.load_versioned::<Value>()?.value.ok_or("lost snapshot")?;
            let ms = now.elapsed().as_secs_f64() * 1000.;
            if loaded != p
                || loaded["team"]["members"].as_array().ok_or("shape")?.len() != n
                || loaded["goals"][0]["jobs"].as_array().ok_or("shape")?.len() != n + 1
                || loaded["goals"][0]["jobs"][0]["attempt"] != json!(warmup + samples)
            {
                return Err("lost snapshot".into());
            }
            if i >= warmup {
                loads.push(ms);
            }
        }
        Ok(
            json!({"implementation":"Rust preview Store<Value>","members":n,
            "samples":samples,"warmup":warmup,"save_ms":writes,"open_load_ms":loads,
            "payload_bytes":serde_json::to_vec(&p)?.len()}),
        )
    })();
    fs::remove_dir_all(&temp)?;
    println!("{}", result?);
    Ok(())
}
