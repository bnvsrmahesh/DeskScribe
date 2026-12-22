use serde_json::{Value, json};
pub fn channels(bytes: &[u8]) -> (Vec<f32>, Vec<f32>) {
    bytes
        .chunks_exact(4)
        .map(|v| {
            (
                i16::from_le_bytes([v[0], v[1]]) as f32 / 32768.,
                i16::from_le_bytes([v[2], v[3]]) as f32 / 32768.,
            )
        })
        .unzip()
}
pub fn silent(data: &[f32]) -> bool {
    data.iter().all(|v| v.abs() < 0.0005)
}
pub fn segment(source: u8, ms: u64, end: u64, text: &str) -> Value {
    json!({"source":source,"ms":ms,"end":end,"speaker":if source==0{"Me"}else{"Remote Participants"},"text":text.trim()})
}
pub fn merge(items: &mut [Value]) {
    items.sort_by_key(|v| (v["ms"].as_u64(), v["source"].as_u64()));
    for i in 1..items.len() {
        if items[i - 1]["source"] != items[i]["source"]
            && items[i - 1]["text"] == items[i]["text"]
            && items[i - 1]["end"].as_u64() > items[i]["ms"].as_u64()
        {
            let mic = if items[i]["source"] == 0 { i } else { i - 1 };
            items[mic]["possibleEcho"] = json!(true);
        }
    }
}
