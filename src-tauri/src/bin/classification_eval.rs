use anyhow::{Context, Result, bail};
use meeting_assistant::classification::{
    ClassificationOutcome, LexicalScore, Thresholds, TranscriptChunk, clean_and_chunk_segments,
    combine_hybrid_scores, score_lexical,
};
use meeting_assistant::embedding_models::{CATALOG, file_sha256};
use meeting_assistant::embeddings::{
    EmbedTask, EmbeddingProvider, FastEmbedOnnxProvider, average_and_normalize,
    build_project_prototype_text, cosine_similarity,
};
use meeting_assistant::models::hf_https_client;
use meeting_assistant::project_schema::Audience;
use meeting_assistant::projects::{ProjectRecord, ProjectTerm, TermKind};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

// ---------- Model Fetch Helper ----------

fn eval_models_root() -> PathBuf {
    if let Ok(p) = std::env::var("DESKSCRIBE_EVAL_MODELS") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    std::env::temp_dir().join("deskscribe_eval_models")
}

fn eval_ort_dll_path() -> PathBuf {
    if let Ok(p) = std::env::var("DESKSCRIBE_ORT_DLL") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from("src-tauri/target/runtime/onnxruntime.dll")
}

fn fetch_file(client: &reqwest::blocking::Client, url: &str, dest: &Path) -> Result<(u64, String)> {
    if dest.exists() && dest.metadata()?.len() > 0 {
        let len = dest.metadata()?.len();
        let sha = file_sha256(dest)?;
        return Ok((len, sha));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("part");
    let mut resp = client
        .get(url)
        .send()
        .with_context(|| format!("GET {url}"))?
        .error_for_status()
        .with_context(|| format!("HTTP status for {url}"))?;
    if let Some(commit) = resp.headers().get("x-repo-commit").and_then(|v| v.to_str().ok()) {
        println!("    x-repo-commit={commit}");
    }
    let mut out = File::create(&tmp)?;
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = std::io::Read::read(&mut resp, &mut buf)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        total += n as u64;
    }
    out.flush()?;
    drop(out);
    fs::rename(&tmp, dest)?;
    let sha = file_sha256(dest)?;
    Ok((total, sha))
}

fn fetch_models(model_ids: &[&str]) -> Result<()> {
    let root = eval_models_root();
    fs::create_dir_all(&root)?;
    let client = hf_https_client()?;
    for id in model_ids {
        let spec = CATALOG
            .iter()
            .find(|m| m.id == *id)
            .with_context(|| format!("Unknown model id: {id}"))?;
        let dir = root.join(spec.id);
        fs::create_dir_all(&dir)?;
        println!("=== {} ({} @ {}) ===", spec.id, spec.repo_id, spec.revision);
        for art in spec.artifacts {
            let url = format!(
                "https://huggingface.co/{}/resolve/{}/{}",
                spec.repo_id, spec.revision, art.remote_path
            );
            let dest = dir.join(art.local_name);
            let (len, sha) = fetch_file(&client, &url, &dest)?;
            println!("  {} ({}): size={len} sha256={sha}", art.local_name, art.remote_path);
        }
    }
    Ok(())
}

// ---------- Deterministic PRNG (SplitMix64) ----------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let idx = (self.next_u64() as usize) % items.len();
        &items[idx]
    }
    fn usize_range(&mut self, max_exclusive: usize) -> usize {
        (self.next_u64() as usize) % max_exclusive
    }
}

// ---------- Synthetic 12-Project Realistic Corpus (540 Transcripts, Zero Leakage) ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
enum Split {
    Train,
    Dev,
    Test,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
enum GroundTruth {
    Project(i64),
    Ambiguous,
    Unknown,
    NonSpeech,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
enum Category {
    StandardEnglish,
    IndianEnglish,
    HinglishLatin,
    HinglishDevanagari,
    AsrTypos,
    SemanticParaphrase,
    LongLateClue,
    CompetingProjects,
    UnknownUnrelated,
    NonSpeechCorrupt,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct EvalSample {
    id: String,
    split: Split,
    truth: GroundTruth,
    category: Category,
    title_hint: Option<String>,
    segments: Vec<Value>,
    chunks: Vec<TranscriptChunk>,
}

struct ProjectSeed {
    id: i64,
    name: &'static str,
    client: &'static str,
    description: &'static str,
    aliases: &'static [&'static str],
    tickets: &'static [&'static str],
    vocab: &'static [&'static str],
    people: &'static [&'static str],
    exclusions: &'static [&'static str],
    // Semantic-only paraphrases (no exact project name or ticket)
    paraphrases: &'static [&'static str],
    // Typo variants for ASR noise
    typos: &'static [&'static str],
    // Hinglish Latin phrases
    hinglish_latin: &'static [&'static str],
    // Hinglish Devanagari phrases
    hinglish_deva: &'static [&'static str],
}

fn project_seeds() -> Vec<ProjectSeed> {
    vec![
        ProjectSeed {
            id: 1,
            name: "Phoenix Payments",
            client: "Meridian Bank",
            description: "Real-time UPI and card settlement gateway, ISO 8583 clearing, chargeback ledger, and merchant payout reconciliation.",
            aliases: &["Phoenix Pay", "PHX Payments"],
            tickets: &["PHXP"],
            vocab: &["UPI", "ISO 8583", "chargeback", "settlement gateway", "merchant payout", "reconciliation"],
            people: &["Ananya", "Karthik", "Rohan"],
            exclusions: &["Phoenix Mobile", "iOS crash"],
            paraphrases: &[
                "The instant bank transfer clearing queue backed up during evening settlement and merchant disbursements needed manual ledger balancing.",
                "Disputed card transactions are hitting the acquiring bank late so we are tuning retry backoff on the payment rails.",
            ],
            typos: &["Fenix Payments", "Pheonix Pay"],
            hinglish_latin: &[
                "Kal raat Phoenix Payments ka UPI settlement batch slow tha, merchant payout reconciliation check karna padega.",
                "Yaar PHXP-412 chargeback flow mein Meridian Bank ka callback timeout aa raha hai.",
            ],
            hinglish_deva: &[
                "कल रात फीनिक्स पेमेंट्स का यूपीआई सेटलमेंट थोड़ा धीमा था, मर्चेंट पेआउट चेक करना है।",
                "मेरिडियन बैंक के कार्ड चार्जबैक और सेटलमेंट गेटवे की रीकंसिलिएशन आज शाम तक पूरी करनी है।",
            ],
        },
        ProjectSeed {
            id: 2,
            name: "Phoenix Mobile",
            client: "Meridian Bank",
            description: "Consumer iOS and Android banking app, biometric login, push notifications, offline passbook, and SwiftUI/Kotlin UI.",
            aliases: &["Phoenix App", "PHX Mobile"],
            tickets: &["PHXM"],
            vocab: &["biometric login", "SwiftUI", "Kotlin", "TestFlight", "push notification", "passbook"],
            people: &["Ananya", "Meera", "Siddharth"],
            exclusions: &["Phoenix Payments", "ISO 8583"],
            paraphrases: &[
                "Users on older handheld devices saw fingerprint unlock freeze on cold launch before the home balance screen finished painting.",
                "We cut a new beta build for store review after fixing the notification badge count on both phone platforms.",
            ],
            typos: &["Fenix Mobile", "Pheonix App"],
            hinglish_latin: &[
                "Aaj Phoenix Mobile ke TestFlight build mein biometric login screen hang ho raha tha.",
                "Meera ne bola PHXM-208 Kotlin passbook scroll jank fix ho gaya hai.",
            ],
            hinglish_deva: &[
                "आज फीनिक्स मोबाइल ऐप के बायोमेट्रिक लॉगिन और पुश नोटिफिकेशन में दिक्कत आ रही थी।",
                "एंड्रॉइड और आईओएस बैंकिंग ऐप का नया बीटा बिल्ड टेस्टिंग के लिए तैयार है।",
            ],
        },
        ProjectSeed {
            id: 3,
            name: "Atlas Core",
            client: "Northstar Logistics",
            description: "Distributed warehouse inventory engine, barcode scanner sync, pallet routing, and PostgreSQL shard replication.",
            aliases: &["Atlas Engine", "Atlas Inventory"],
            tickets: &["ATLC"],
            vocab: &["barcode scanner", "pallet routing", "warehouse inventory", "shard replication", "SKU stock"],
            people: &["Vikram", "Priya", "Dev"],
            exclusions: &["Atlas Analytics", "Looker dashboard"],
            paraphrases: &[
                "Handheld dock scanners lost sync with the central stock ledger when forklift operators moved crates between cold storage aisles.",
                "Database replicas fell behind during morning receiving spikes so bin availability counts lagged by four minutes.",
            ],
            typos: &["Attlas Core", "Atlass Engine"],
            hinglish_latin: &[
                "Atlas Core mein barcode scanner sync delay aa raha hai, warehouse inventory count match nahi ho raha.",
                "Vikram ATLC-319 pallet routing shard lag aaj fix kar dega.",
            ],
            hinglish_deva: &[
                "एटलस कोर वेयरहाउस इन्वेंटरी और बारकोड स्कैनर सिंक में सुबह देरी हो रही थी।",
                "पैलेट रूटिंग और स्टॉक लेजर रेप्लिकेशन का लोड टेस्ट आज दोपहर चलेगा।",
            ],
        },
        ProjectSeed {
            id: 4,
            name: "Atlas Analytics",
            client: "Northstar Logistics",
            description: "Executive BI dashboards, Snowflake ETL pipelines, Looker semantic models, freight cost forecasting, and SLA heatmaps.",
            aliases: &["Atlas BI", "Atlas Reporting"],
            tickets: &["ATLA"],
            vocab: &["Snowflake", "Looker", "ETL pipeline", "freight forecasting", "SLA heatmap", "dbt model"],
            people: &["Vikram", "Neha", "Arjun"],
            exclusions: &["Atlas Core", "barcode scanner"],
            paraphrases: &[
                "The overnight warehouse transformation jobs finished late so executive margin charts showed yesterday's regional freight averages.",
                "We refactored the semantic layer metrics so weekly on-time delivery heatmaps match the finance spreadsheet.",
            ],
            typos: &["Attlas Analytics", "Atlass BI"],
            hinglish_latin: &[
                "Atlas Analytics ka Snowflake ETL pipeline subah 6 baje fail hua, Looker SLA heatmap refresh nahi hua.",
                "Neha ATLA-114 dbt model ka freight forecasting query optimize kar rahi hai.",
            ],
            hinglish_deva: &[
                "एटलस एनालिटिक्स के स्नोफ्लेक ईटीएल पाइपलाइन और लूकर डैशबोर्ड आज सुबह रिफ्रेश नहीं हुए।",
                "फ्रेट कॉस्ट फोरकास्टिंग और एसएलए हीटमैप की रिपोर्ट क्लाइंट को शाम को भेजनी है।",
            ],
        },
        ProjectSeed {
            id: 5,
            name: "Vanguard Cloud",
            client: "Helios Energy",
            description: "Kubernetes multi-region cluster migration, Terraform IaC modules, zero-downtime ingress failover, and Prometheus alerting.",
            aliases: &["Vanguard Infra", "Vanguard K8s"],
            tickets: &["VGCL"],
            vocab: &["Kubernetes", "Terraform", "ingress failover", "Prometheus", "Helm chart", "VPC peering"],
            people: &["Rohan", "Kavita", "Suresh"],
            exclusions: &["Vanguard Compliance", "SOC2 audit"],
            paraphrases: &[
                "Container orchestration nodes drained cleanly in the primary zone while automated traffic routing shifted workloads to the standby region.",
                "Infrastructure provisioning templates now pin network peering rules and alert thresholds across all production clusters.",
            ],
            typos: &["Vangard Cloud", "Vanguards Infra"],
            hinglish_latin: &[
                "Vanguard Cloud ke Kubernetes cluster mein Terraform ingress failover test pass ho gaya.",
                "Kavita ne VGCL-509 Prometheus alert rules aur Helm chart update kar diya hai.",
            ],
            hinglish_deva: &[
                "वैनगार्ड क्लाउड के कुबेरनेट्स क्लस्टर और टेराफॉर्म फेलओवर का ड्रिल सफल रहा।",
                "प्रोमेथियस अलर्टिंग और वीपीसी पीयरिंग का सेटअप आज शाम तक पूरा हो जाएगा।",
            ],
        },
        ProjectSeed {
            id: 6,
            name: "Vanguard Compliance",
            client: "Helios Energy",
            description: "SOC 2 Type II evidence collection, ISO 27001 controls, vendor risk questionnaires, access recertification, and audit readiness.",
            aliases: &["Vanguard Audit", "Vanguard GRC"],
            tickets: &["VGCP"],
            vocab: &["SOC 2", "ISO 27001", "access recertification", "vendor risk", "audit evidence", "policy attestation"],
            people: &["Kavita", "Deepak", "Shreya"],
            exclusions: &["Vanguard Cloud", "Helm chart"],
            paraphrases: &[
                "External assessors requested quarterly user entitlement reviews and signed security policy attestations for every privileged operator.",
                "We closed the remaining control gaps in the third-party vendor questionnaire before the annual certification window opens.",
            ],
            typos: &["Vangard Compliance", "Vangaurd Audit"],
            hinglish_latin: &[
                "Vanguard Compliance ke liye SOC 2 audit evidence aur quarterly access recertification Friday tak upload karna hai.",
                "Deepak VGCP-221 ISO 27001 vendor risk questionnaire review kar raha hai.",
            ],
            hinglish_deva: &[
                "वैनगार्ड कम्प्लायंस के एसओसी 2 ऑडिट और आईएसओ 27001 दस्तावेज़ शुक्रवार तक जमा करने हैं।",
                "वेंडर रिस्क और एक्सेस रीसर्टिफिकेशन की जांच पूरी हो गई है।",
            ],
        },
        ProjectSeed {
            id: 7,
            name: "Kaveri Retail",
            client: "Kaveri Group",
            description: "Omnichannel POS checkout, loyalty points redemption, GST invoicing, store catalog sync, and festive discount engine.",
            aliases: &["Kaveri POS", "Kaveri Storefront"],
            tickets: &["KAVR"],
            vocab: &["POS checkout", "loyalty points", "GST invoicing", "festive discount", "store catalog"],
            people: &["Priya", "Nikhil", "Tanvi"],
            exclusions: &["Kaveri Logistics", "fleet telemetry"],
            paraphrases: &[
                "Cashiers reported that coupon stacking at checkout miscalculated tax line items when shoppers redeemed reward balances.",
                "In-store price tags and online promotional bundles now share a single discount rulebook ahead of the weekend sale.",
            ],
            typos: &["Kavery Retail", "Caveri POS"],
            hinglish_latin: &[
                "Kaveri Retail ke POS checkout mein festive discount aur loyalty points redemption ek saath apply nahi ho raha.",
                "Nikhil KAVR-611 GST invoicing rounding issue fix kar raha hai.",
            ],
            hinglish_deva: &[
                "कावेरी रिटेल के पीओएस चेकआउट में लॉयल्टी पॉइंट्स और जीएसटी इनवॉइसिंग की दिक्कत ठीक करनी है।",
                "स्टोर कैटलॉग सिंक और फेस्टिव डिस्काउंट इंजन कल लाइव होगा।",
            ],
        },
        ProjectSeed {
            id: 8,
            name: "Kaveri Logistics",
            client: "Kaveri Group",
            description: "Last-mile delivery routing, GPS fleet telemetry, driver dispatch app, cold-chain temperature sensors, and hub handoffs.",
            aliases: &["Kaveri Fleet", "Kaveri Dispatch"],
            tickets: &["KAVL"],
            vocab: &["last-mile", "fleet telemetry", "driver dispatch", "cold-chain", "GPS ping", "hub handoff"],
            people: &["Nikhil", "Aditya", "Pooja"],
            exclusions: &["Kaveri Retail", "POS checkout"],
            paraphrases: &[
                "Refrigerated vans triggered thermal alerts on the highway leg so dispatch reassigned two perishable drops to a closer depot.",
                "Route optimization shaved twelve minutes off urban parcel runs by batching apartment stops along the same corridor.",
            ],
            typos: &["Kavery Logistics", "Caveri Fleet"],
            hinglish_latin: &[
                "Kaveri Logistics mein cold-chain sensor aur GPS ping delay aa raha tha hub handoff pe.",
                "Aditya KAVL-304 driver dispatch last-mile route optimization deploy kar raha hai.",
            ],
            hinglish_deva: &[
                "कावेरी लॉजिस्टिक्स के लास्ट-माइल डिलीवरी रूट और जीपीएस फ्लीट टेलीमेट्री में सुधार किया गया है।",
                "कोल्ड-चेन टेम्परेचर सेंसर और ड्राइवर डिस्पैच ऐप का अपडेट आज आएगा।",
            ],
        },
        ProjectSeed {
            id: 9,
            name: "Nakshatra AI",
            client: "Veridian Labs",
            description: "On-device Whisper ASR fine-tuning, ONNX quantization, RAG retrieval evaluation, prompt guardrails, and latency profiling.",
            aliases: &["Nakshatra ML", "Nakshatra Models"],
            tickets: &["NKAI"],
            vocab: &["Whisper ASR", "ONNX quantization", "RAG retrieval", "prompt guardrails", "WER benchmark"],
            people: &["Siddharth", "Isha", "Varun"],
            exclusions: &["Nakshatra Data", "Kafka ingestion"],
            paraphrases: &[
                "Quantizing the speech encoder cut CPU inference time in half while keeping word error rate flat on accented audio clips.",
                "We evaluated hybrid dense-and-keyword retrieval precision on held-out transcripts before locking the ranking thresholds.",
            ],
            typos: &["Nakshathra AI", "Nakshtra ML"],
            hinglish_latin: &[
                "Nakshatra AI ka ONNX quantization aur Whisper ASR WER benchmark kal complete ho gaya.",
                "Isha NKAI-778 RAG retrieval aur prompt guardrails tune kar rahi hai.",
            ],
            hinglish_deva: &[
                "नक्षत्र एआई के व्हिस्पर एएसआर और ओएनएनएक्स क्वांटाइजेशन का बेंचमार्क पूरा हो गया।",
                "रैग रिट्रीवल और प्रॉम्प्ट गार्डरेल्स की लेटेंसी प्रोफाइलिंग आज करेंगे।",
            ],
        },
        ProjectSeed {
            id: 10,
            name: "Nakshatra Data",
            client: "Veridian Labs",
            description: "Apache Kafka event ingestion, Iceberg lakehouse tables, schema registry governance, CDC connectors, and PII masking.",
            aliases: &["Nakshatra Lakehouse", "Nakshatra Streams"],
            tickets: &["NKDT"],
            vocab: &["Kafka", "Iceberg", "schema registry", "CDC connector", "PII masking", "lakehouse"],
            people: &["Varun", "Ritu", "Karan"],
            exclusions: &["Nakshatra AI", "Whisper ASR"],
            paraphrases: &[
                "Streaming change-data-capture pipelines compacted hourly parquet partitions and scrubbed personal identifiers before landing in bronze tables.",
                "A breaking column type change was caught by the event contract registry before downstream consumers stalled.",
            ],
            typos: &["Nakshathra Data", "Nakshtra Streams"],
            hinglish_latin: &[
                "Nakshatra Data mein Kafka CDC connector aur Iceberg lakehouse compaction slow chal raha hai.",
                "Ritu NKDT-145 schema registry aur PII masking policy verify kar rahi hai.",
            ],
            hinglish_deva: &[
                "नक्षत्र डेटा के काफ्का इंजेशन और आइसबर्ग लेकहाउस टेबल में पीआईआई मास्किंग जुड़ गई है।",
                "स्कीमा रजिस्ट्री और सीडीसी कनेक्टर का सिंक आज रात चलेगा।",
            ],
        },
        ProjectSeed {
            id: 11,
            name: "Horizon CRM",
            client: "Apex Telecom",
            description: "Enterprise sales pipeline, Salesforce lead sync, customer ticketing portal, churn risk alerts, and account hierarchy.",
            aliases: &["Horizon Sales", "Horizon Support"],
            tickets: &["HRZC"],
            vocab: &["Salesforce", "lead sync", "ticketing portal", "churn risk", "account hierarchy"],
            people: &["Arjun", "Divya", "Manish"],
            exclusions: &["Horizon Billing", "prorated invoice"],
            paraphrases: &[
                "Account executives noticed duplicate prospect records after the nightly CRM connector merged subsidiary branches incorrectly.",
                "Support escalations now trigger automated retention alerts for enterprise renewals coming up next quarter.",
            ],
            typos: &["Horizen CRM", "Horizn Sales"],
            hinglish_latin: &[
                "Horizon CRM ka Salesforce lead sync aur account hierarchy mapping check karna hai.",
                "Divya HRZC-882 ticketing portal churn risk alert rule update kar rahi hai.",
            ],
            hinglish_deva: &[
                "होराइजन सीआरएम में सेल्सफोर्स लीड सिंक और कस्टमर टिकटिंग पोर्टल की जांच करनी है।",
                "अकाउंट हायरार्की और चर्न रिस्क अलर्ट अगले हफ्ते लाइव होंगे।",
            ],
        },
        ProjectSeed {
            id: 12,
            name: "Horizon Billing",
            client: "Apex Telecom",
            description: "Postpaid telecom usage rating, prorated invoice PDFs, dunning retries, roaming CDR mediation, and revenue recognition.",
            aliases: &["Horizon Invoicing", "Horizon Mediation"],
            tickets: &["HRZB"],
            vocab: &["usage rating", "prorated invoice", "dunning", "roaming CDR", "revenue recognition"],
            people: &["Manish", "Sneha", "Gaurav"],
            exclusions: &["Horizon CRM", "Salesforce"],
            paraphrases: &[
                "International roaming call records arrived out of order, causing mid-cycle plan upgrades to generate incorrect statement totals.",
                "Automated payment reminder sequences paused cleanly once partial bank wires posted against overdue enterprise accounts.",
            ],
            typos: &["Horizen Billing", "Horizn Invoicing"],
            hinglish_latin: &[
                "Horizon Billing mein roaming CDR mediation aur prorated invoice PDF mismatch aaya hai.",
                "Sneha HRZB-451 dunning retry aur revenue recognition ledger reconcile kar rahi hai.",
            ],
            hinglish_deva: &[
                "होराइजन बिलिंग में रोमिंग सीडीआर और प्रोरेटेड इनवॉइस पीडीएफ का मिलान करना है।",
                "पोस्टपेड यूसेज रेटिंग और डनिंग रीट्राई का बैच आज रात चलेगा।",
            ],
        },
    ]
}

fn build_project_records(seeds: &[ProjectSeed]) -> Vec<ProjectRecord> {
    seeds
        .iter()
        .map(|s| {
            let mut terms = Vec::new();
            let mut tid = s.id * 100;
            for &a in s.aliases {
                tid += 1;
                terms.push(ProjectTerm {
                    id: tid,
                    project_id: s.id,
                    kind: TermKind::Alias,
                    value: a.into(),
                    normalized_value: a.to_lowercase(),
                });
            }
            for &t in s.tickets {
                tid += 1;
                terms.push(ProjectTerm {
                    id: tid,
                    project_id: s.id,
                    kind: TermKind::TicketPrefix,
                    value: t.into(),
                    normalized_value: t.to_lowercase(),
                });
            }
            for &v in s.vocab {
                tid += 1;
                terms.push(ProjectTerm {
                    id: tid,
                    project_id: s.id,
                    kind: TermKind::Vocabulary,
                    value: v.into(),
                    normalized_value: v.to_lowercase(),
                });
            }
            for &p in s.people {
                tid += 1;
                terms.push(ProjectTerm {
                    id: tid,
                    project_id: s.id,
                    kind: TermKind::Person,
                    value: p.into(),
                    normalized_value: p.to_lowercase(),
                });
            }
            for &e in s.exclusions {
                tid += 1;
                terms.push(ProjectTerm {
                    id: tid,
                    project_id: s.id,
                    kind: TermKind::Exclusion,
                    value: e.into(),
                    normalized_value: e.to_lowercase(),
                });
            }
            ProjectRecord {
                id: s.id,
                name: s.name.into(),
                normalized_name: s.name.to_lowercase(),
                folder_key: s.name.into(),
                code: s.tickets[0].into(),
                client: s.client.into(),
                description: s.description.into(),
                color: "#2563eb".into(),
                archived_at: None,
                default_audience: Audience::Internal,
                revision: 1,
                created_at: "2026-12-24T00:00:00Z".into(),
                updated_at: "2026-12-24T00:00:00Z".into(),
                terms,
            }
        })
        .collect()
}

fn make_segments(lines: &[String], step_ms: u64) -> Vec<Value> {
    lines
        .iter()
        .enumerate()
        .map(|(i, t)| {
            json!({
                "speaker": if i % 2 == 0 { "Speaker 1" } else { "Speaker 2" },
                "startMs": (i as u64) * step_ms,
                "endMs": ((i as u64) + 1) * step_ms,
                "text": t
            })
        })
        .collect()
}

fn split_series_cadence(split: Split, idx: usize) -> &'static str {
    match split {
        Split::Train => {
            const S: &[&str] = &[
                "Q1 planning series",
                "February sprint cycle",
                "March stabilization track",
                "early onboarding checkpoint",
                "spring backlog grooming",
            ];
            S[idx % S.len()]
        }
        Split::Dev => {
            const S: &[&str] = &[
                "Q2 mid-cycle readiness review",
                "June integration checkpoint",
                "pre-beta verification huddle",
                "staging cutover sync",
            ];
            S[idx % S.len()]
        }
        Split::Test => {
            const S: &[&str] = &[
                "Q4 production hardening review",
                "November launch-window war room",
                "December post-release audit",
                "year-end reliability checkpoint",
                "customer escalation debrief",
                "winter deployment dry run",
            ];
            S[idx % S.len()]
        }
    }
}

fn generate_project_sample(
    rng: &mut Rng,
    seed: &ProjectSeed,
    split: Split,
    cat: Category,
    idx: usize,
) -> EvalSample {
    let split_tag = match split {
        Split::Train => "tr",
        Split::Dev => "dv",
        Split::Test => "te",
    };
    // Partition ticket ranges strictly by split to prevent accidental cross-split overlap.
    let ticket_base = match split {
        Split::Train => 100,
        Split::Dev => 400,
        Split::Test => 700,
    };
    let ticket_num = ticket_base + (idx * 13) + rng.usize_range(11);
    let v1 = seed.vocab[(idx + rng.usize_range(seed.vocab.len())) % seed.vocab.len()];
    let v2 = seed.vocab[(idx + 1 + rng.usize_range(seed.vocab.len())) % seed.vocab.len()];
    let person = seed.people[(idx + match split { Split::Train => 0, Split::Dev => 1, Split::Test => 2 }) % seed.people.len()];
    let alias = seed.aliases[(idx + match split { Split::Train => 0, Split::Dev => 1, Split::Test => 0 }) % seed.aliases.len()];
    let ticket = format!("{}-{}", seed.tickets[0], ticket_num);
    let cadence = split_series_cadence(split, idx);
    let mut step_ms = 15_000u64;

    let (title_hint, lines): (Option<String>, Vec<String>) = match cat {
        Category::StandardEnglish => {
            let openers = match split {
                Split::Train => [
                    format!("Let's review the {cadence} progress for {} with {} (session #{idx}).", seed.name, seed.client),
                    format!("Kickoff check-in for {cadence} on {} covering {} and {} (#{idx}).", alias, v1, v2),
                ],
                Split::Dev => [
                    format!("Sprint standup during {cadence} for {} — {} walked through {} (#{idx}).", seed.name, person, ticket),
                    format!("Architecture sync for {cadence} on {} ({}) focusing on {} (#{idx}).", alias, seed.client, v1),
                ],
                Split::Test => [
                    format!("Release readiness review for {cadence} on {} ahead of {} sign-off (#{idx}).", seed.name, seed.client),
                    format!("Triage call during {cadence} on {} where {} reported a regression in {} (#{idx}).", alias, person, v1),
                ],
            };
            let middles = [
                format!("Ticket {} tracks the {} fix and {} validation for milestone {}.", ticket, v1, v2, idx + 1),
                format!("{} confirmed the {} rollout for {} is scheduled for Thursday window {}.", person, v2, seed.name, idx + 1),
                format!("We need {} tests green before deploying {} changes in batch {}.", v1, alias, idx + 1),
            ];
            (
                Some(format!("{} Sync", seed.name)),
                vec![
                    openers[idx % openers.len()].clone(),
                    rng.pick(&middles).clone(),
                    format!("Action item for {}: update {} and verify {} metrics after {}.", person, ticket, v2, cadence),
                ],
            )
        }
        Category::IndianEnglish => {
            let lines = match split {
                Split::Train => vec![
                    format!("Hi team, for the {cadence} please do the needful on {} before EOD (#{idx}).", ticket),
                    format!("{} mentioned {} {} build is preponed to Wednesday for {} demo.", person, seed.name, v1, seed.client),
                    format!("Please revert back once {} is verified in staging for wave {}.", v2, idx + 1),
                ],
                Split::Dev => vec![
                    format!("Good morning all, let us quickly align on {} deliverables for {cadence} (#{idx}).", alias),
                    format!("{} has already raised {} for the {} issue, we will close it today itself.", person, ticket, v1),
                    format!("Let's keep {} stakeholders in the loop regarding {} checklist {}.", seed.client, v2, idx + 1),
                ],
                Split::Test => vec![
                    format!("One small doubt during {cadence} on {} — is {} sign-off pending from {} (#{idx})?", seed.name, v1, seed.client),
                    format!("{} confirmed {} is tested end-to-end and {} logs look clean.", person, ticket, v2),
                    format!("Fine then, we will push the {} patch in tonight's deployment window {}.", alias, idx + 1),
                ],
            };
            (None, lines)
        }
        Category::HinglishLatin => {
            let base = seed.hinglish_latin[idx % seed.hinglish_latin.len()];
            let split_lead = match split {
                Split::Train => format!("Haan team, {cadence} shuru karte hain (round {}). {}", idx + 1, base),
                Split::Dev => format!("Chalo {cadence} ke liye quick update lete hain (check {}). {}", idx + 1, base),
                Split::Test => format!("Aaj ka {cadence} call start karte hain (item {}). {}", idx + 1, base),
            };
            let lines = vec![
                split_lead,
                format!("{} ne bola {} aur {} ka testing sham tak complete ho jayega.", person, v1, v2),
                format!("Theek hai, {} pe comment daal dena {} ke liye.", ticket, seed.client),
            ];
            (None, lines)
        }
        Category::HinglishDevanagari => {
            let base = seed.hinglish_deva[idx % seed.hinglish_deva.len()];
            let split_note = match split {
                Split::Train => format!("({cadence} चरण {}) {}", idx + 1, base),
                Split::Dev => format!("({cadence} समीक्षा {}) {}", idx + 1, base),
                Split::Test => format!("({cadence} जांच {}) {}", idx + 1, base),
            };
            let lines = vec![
                split_note,
                format!("{} टीम के साथ {} और {} पर {} टिकट के लिए रिव्यू होगा।", seed.client, v1, v2, ticket),
            ];
            (None, lines)
        }
        Category::AsrTypos => {
            let typo = seed.typos[idx % seed.typos.len()];
            let split_open = match split {
                Split::Train => format!("During {cadence} on {} we logged a snag in {} for {} (#{idx}).", typo, v1, seed.client),
                Split::Dev => format!("In the {cadence} triage on {} we reproduced an error in {} with {} (#{idx}).", typo, v1, seed.client),
                Split::Test => format!("On {} during {cadence} we saw a late regression in {} during the {} run (#{idx}).", typo, v1, seed.client),
            };
            let lines = vec![
                split_open,
                format!("{} is tracking {} and will patch {} under {} by tomorrow.", person, v2, typo, ticket),
            ];
            (None, lines)
        }
        Category::SemanticParaphrase => {
            // Pure semantic paraphrase: no exact project name, alias, or ticket prefix.
            // Split-specific framing ensures zero duplicate transcripts across splits.
            let para = seed.paraphrases[idx % seed.paraphrases.len()];
            let opener = match split {
                Split::Train => format!("Let's walk through the {cadence} operational blockers and staffing priorities (batch {}).", idx + 1),
                Split::Dev => format!("Before the {cadence} checkpoint, let's summarize our engineering risks (item {}).", idx + 1),
                Split::Test => format!("For today's {cadence} review, here is the latest field incident summary (case {}).", idx + 1),
            };
            let lines = vec![
                opener,
                para.to_string(),
                format!("{} will follow up with the engineering team on {} and {} after lunch.", person, v1, v2),
            ];
            (None, lines)
        }
        Category::LongLateClue => {
            // Genuine hour-long meeting (>= 60 minutes, > 24 chunks) where project clues appear ONLY in the final 3 minutes.
            step_ms = 30_000; // 124 segments * 30s = 3,720,000 ms = 62 minutes
            let mut lines = Vec::with_capacity(124);
            let filler_pool = [
                "Can everyone hear me clearly on the conference bridge? My Bluetooth headset switched audio outputs a moment ago while I was moving between conference rooms, so let me double check the microphone input meter and confirm there is no echo before we start walking through the general administrative announcements for this week.",
                "Let's give folks two more minutes to join from the previous standup because several people had overlapping calendar blocks this morning. In the meantime, please remember to submit your monthly expense receipts and timesheet approvals before Friday evening so payroll processing stays right on schedule without manual reminders.",
                "Before we dive into any technical discussion, facilities asked me to share that the air conditioning unit on the fourth floor east wing is scheduled for preventive maintenance tomorrow morning between nine and eleven, so anyone booking focus rooms should pick the west wing or the quiet booths near the cafeteria.",
                "Quick reminder that the quarterly all-hands slide deck link was posted in the general announcements channel yesterday afternoon. If you have questions for the executive Q and A panel, drop them into the anonymous form before Wednesday noon so the moderators can group similar themes together cleanly.",
                "We should also keep our cross-team retrospectives under thirty minutes going forward so people have a short buffer between video calls. Several managers noted that back-to-back hour blocks leave zero time to write down follow-up notes or stretch between sessions during busy sprint weeks.",
                "Let me share my browser window now and walk through the shared workspace hygiene checklist. Let me know once the document renders clearly on your monitor, and tell me if I should increase the zoom level one notch for anyone dialing in from a smaller laptop display today.",
                "First up on general housekeeping, IT operations finished rotating the conference room display cables and updated the guest wireless instructions near reception. If a visitor needs temporary internet access, the front desk can generate a twenty-four hour voucher code directly from the lobby tablet.",
                "Looking at the shared team calendar for next month, we have two regional public holidays falling on consecutive Mondays, so please mark your out-of-office blocks early and name a backup reviewer for routine pull requests so nothing sits idle while folks are traveling with family.",
                "Another administrative item from the workplace committee: the new ergonomic desk chairs arrived on Tuesday, and anyone who requested a lumbar adjustment or monitor arm installation can pick a fifteen-minute slot on the facilities spreadsheet before the vendor technician wraps up on Thursday afternoon.",
                "Finally, on general onboarding and documentation hygiene, we archived last year's stale wiki pages into the read-only reference space so search results stay tidy. Please update your team handbook links if you still have bookmarks pointing at the older folder hierarchy from two quarters ago.",
            ];
            for k in 0..121 {
                let base = filler_pool[(k + idx + (seed.id as usize)) % filler_pool.len()];
                lines.push(format!(
                    "{base} [Minute {:.1} general housekeeping note {} during {cadence}.]",
                    (k as f64) * 0.5,
                    k + 1
                ));
            }
            lines.push(format!(
                "With three minutes remaining in this {cadence} call, let's switch to the actual project topic: {} ({}) release blockers on {}.",
                seed.name, seed.client, v1
            ));
            lines.push(format!(
                "{} traced {} to {} and posted the verification patch for {} ahead of sign-off.",
                person, ticket, v2, alias
            ));
            lines.push(format!(
                "Let's make sure {} ({}) owners confirm {} before tomorrow's freeze.",
                seed.name, alias, ticket
            ));
            (None, lines)
        }
        _ => unreachable!(),
    };

    let segments = make_segments(&lines, step_ms);
    let chunks = clean_and_chunk_segments(&segments, 256, 32);
    EvalSample {
        id: format!("{split_tag}_p{}_{:?}_{idx}", seed.id, cat),
        split,
        truth: GroundTruth::Project(seed.id),
        category: cat,
        title_hint,
        segments,
        chunks,
    }
}

fn all_unordered_project_pairs(n: usize) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    for i in 0..n {
        pairs.push((i, (i + 1) % n));
    }
    for gap in 2..=(n / 2) {
        for i in 0..n {
            let j = (i + gap) % n;
            let pair = if i < j { (i, j) } else { (j, i) };
            if !pairs.contains(&pair) {
                pairs.push(pair);
            }
        }
    }
    pairs
}

fn generate_special_sample(
    _rng: &mut Rng,
    seeds: &[ProjectSeed],
    split: Split,
    cat: Category,
    idx: usize,
) -> EvalSample {
    let split_tag = match split {
        Split::Train => "tr",
        Split::Dev => "dv",
        Split::Test => "te",
    };
    match cat {
        Category::CompetingProjects => {
            let pairs = all_unordered_project_pairs(seeds.len());
            let offset = match split {
                Split::Dev => 0,
                Split::Test => 10,
                Split::Train => 40,
            };
            let (a_idx, b_idx) = pairs[(offset + idx) % pairs.len()];
            let a = &seeds[a_idx];
            let b = &seeds[b_idx];
            let cadence = split_series_cadence(split, idx);
            let lines = vec![
                format!(
                    "Joint leadership sync ({cadence} #{idx}) covering both {} ({}) and {} ({}).",
                    a.name, a.vocab[idx % a.vocab.len()], b.name, b.vocab[idx % b.vocab.len()]
                ),
                format!(
                    "First half: {} ticket {}-{} on {} is ready for QA sign-off.",
                    a.name, a.tickets[0], 210 + offset + idx, a.vocab[(idx + 1) % a.vocab.len()]
                ),
                format!(
                    "Second half: {} ticket {}-{} on {} needs {} review before handoff.",
                    b.name, b.tickets[0], 310 + offset + idx, b.vocab[(idx + 1) % b.vocab.len()], b.people[idx % b.people.len()]
                ),
            ];
            let segments = make_segments(&lines, 15_000);
            let chunks = clean_and_chunk_segments(&segments, 256, 32);
            EvalSample {
                id: format!("{split_tag}_competing_{idx}"),
                split,
                truth: GroundTruth::Ambiguous,
                category: cat,
                title_hint: Some(format!("Cross-Team Sync #{}", offset + idx + 1)),
                segments,
                chunks,
            }
        }
        Category::UnknownUnrelated => {
            let topics: [(&str, &str, &str); 32] = [
                ("Welcome to the annual HR benefits enrollment Q&A session.", "Dental and vision coverage elections close on the fifteenth of next month.", "Upload dependent verification documents through the self-service portal."),
                ("Quick chat about Friday team lunch and dietary preferences.", "Should we reserve tables at the South Indian restaurant near Indiranagar or order biryani?", "Let's lock in the final headcount by Thursday noon."),
                ("IT helpdesk walkthrough for renewing laptop VPN certificates.", "If Wi-Fi drops in conference room B, reconnect to the corporate SSID.", "No configuration changes are required on personal phones."),
                ("Annual fire drill and building evacuation briefing for floor six.", "Use the north stairwell and assemble near the west parking gate.", "Elevators remain locked during the ten-minute safety exercise."),
                ("Aaj sham ko cricket turf booking ka plan confirm karna hai.", "Subah saat baje ground pe milte hain, sab log paani aur caps leke aana.", "Overs limit aath rakhenge taaki sabko batting mile."),
                ("General career coaching check-in on executive presentation skills.", "Focus on crisp decision framing and concise narrative arcs next quarter.", "Practice pacing with a five-minute dry run before leadership reviews."),
                ("Office pantry vendor tasting and coffee machine maintenance review.", "Facilities will swap the espresso grinder burrs over the weekend.", "Add herbal tea suggestions to the floor feedback sheet."),
                ("Quarterly parking pass renewal and shuttle bus route survey.", "The morning shuttle from Whitefield will depart ten minutes earlier starting Monday.", "Badge stickers can be collected from security reception."),
                ("New hire orientation session on company holidays and leave balances.", "Floating holidays can be booked directly in the attendance calendar.", "Reach out to people operations for parental leave paperwork."),
                ("Workplace ergonomics workshop covering chair height and monitor distance.", "Keep screen tops aligned with eye level to reduce neck strain.", "Standing desk converters are available on request from facilities."),
                ("Quarterly townhall rehearsal and microphone soundcheck in the auditorium.", "Slides will advance from the lectern clicker while remote folks join via livestream.", "Keep Q and A moderation prompts concise."),
                ("Corporate travel policy refresher for domestic flight and hotel bookings.", "Submit hotel folios and boarding passes within seven days of returning.", "Per-diem meal caps were updated for metro cities this year."),
                ("Annual information security awareness training on phishing and badge tailgating.", "Never share one-time passcodes over chat or phone calls.", "Report suspicious attachments immediately using the inbox button."),
                ("Book club meetup discussing biographies and nonfiction reading lists.", "Next month's pick is a history of industrial design and typography.", "Drop your chapter notes in the social channel before Friday."),
                ("Facilities renovation schedule for the seventh-floor break room.", "Painting and flooring work runs Saturday morning through Sunday evening.", "Temporary water dispensers are placed near the central elevator lobby."),
                ("Weekend trekking group planning for Nandi Hills sunrise carpool.", "Meet at the toll plaza at five fifteen so we beat traffic.", "Carry rain jackets and trail snacks in a light daypack."),
                ("Annual performance cycle timeline and peer feedback writing tips.", "Give specific behavioral examples rather than vague adjectives.", "Self-reflections open on Monday and close two weeks later."),
                ("Volunteer day coordination with the neighborhood tree-planting drive.", "Gloves, saplings, and refreshments will be provided at the park gate.", "Sign the community waiver form before Saturday morning."),
                ("Office library inventory cleanup and magazine subscription renewal.", "Return overdue hardcovers to the wooden shelf near reception.", "Suggest two new print journals for the lounge table."),
                ("Parenting support circle sharing summer camp recommendations.", "Several robotics and swimming camps open registration next week.", "Compare commute times before locking in the June schedule."),
                ("Diwali potluck and ethnic wear celebration planning committee.", "Decorations go up Thursday afternoon and sweets arrive Friday morning.", "Sign up on the potluck sheet so we avoid duplicate starters."),
                ("Cycling club briefing for the Sunday forty-kilometer lake loop.", "Check tire pressure and carry a spare tube plus mini pump.", "We will stop for filter coffee near the halfway turnaround."),
                ("Corporate tax declaration window reminder for house rent receipts.", "Upload landlord PAN details and investment proofs before the cutoff date.", "Payroll helpdesk holds office hours every Tuesday afternoon."),
                ("Photography hobby group critique on street lighting and composition.", "Try shooting at golden hour with a wider aperture for softer backgrounds.", "Share three unedited frames for next Friday's review."),
                ("Gym membership subsidy renewal and yoga class timetable update.", "Evening mat sessions move to Tuesday and Thursday at six thirty.", "Bring your own towel and water bottle to the studio."),
                ("Laptop hardware refresh logistics for expiring three-year leases.", "Back up local desktop folders before scheduling your swap appointment.", "Return power bricks and dongles together with the old chassis."),
                ("Toastmasters practice session focusing on impromptu table topics.", "Aim for a clear opening hook and a confident closing sentence.", "Timer cards will flash green at one minute and red at two."),
                ("Blood donation camp registration and donor eligibility briefing.", "Eat a full breakfast and hydrate well before your morning slot.", "Medical staff will set up beds in the ground-floor training hall."),
                ("Aaj office farewell party ke gifts aur cake ka arrangement discuss karte hain.", "Card pe sabke signatures dopahar teen baje tak collect kar lena.", "Conference hall paanch baje book kar diya gaya hai."),
                ("Indoor badminton tournament bracket draw and court booking rules.", "Matches will be played to fifteen points with non-marking shoes required.", "Mixed doubles semifinals start Saturday afternoon at four."),
                ("First-aid kit audit and CPR refresher course enrollment for floor wardens.", "Check expiration dates on bandages and antiseptic wipes this week.", "Certified trainers will run a two-hour hands-on workshop next Wednesday."),
                ("Sustainability committee brainstorm on reducing single-use cups in the pantry.", "Ceramic mugs will replace paper sleeves at every coffee station.", "Track weekly waste bin weights to measure progress."),
            ];
            let offset = match split {
                Split::Dev => 0,
                Split::Test => 10,
                Split::Train => 0,
            };
            let (l1, l2, l3) = topics[(offset + idx) % topics.len()];
            let chosen = vec![l1.to_string(), l2.to_string(), l3.to_string()];
            let segments = make_segments(&chosen, 15_000);
            let chunks = clean_and_chunk_segments(&segments, 256, 32);
            EvalSample {
                id: format!("{split_tag}_unknown_{idx}"),
                split,
                truth: GroundTruth::Unknown,
                category: cat,
                title_hint: None,
                segments,
                chunks,
            }
        }
        Category::NonSpeechCorrupt => {
            let offset = match split {
                Split::Dev => 0,
                Split::Test => 4,
                Split::Train => 0,
            };
            let k = offset + idx;
            let variants: Vec<Vec<Value>> = vec![
                vec![],
                vec![json!({"speaker": "System", "startMs": 0, "endMs": 5000, "text": "[Silence]"})],
                vec![
                    json!({"speaker": "System", "startMs": 0, "endMs": 5000, "text": "[Music]"}),
                    json!({"speaker": "System", "startMs": 5000, "endMs": 9000, "text": "(blank audio)"}),
                ],
                vec![json!({"speaker": "Mic", "startMs": 0, "endMs": 3000, "text": "   "})],
                vec![json!({"speaker": "System", "startMs": 0, "endMs": 12000, "text": "[Applause]"})],
                vec![json!({"speaker": "Mic", "startMs": 0, "endMs": 8000, "text": "..."})],
                vec![
                    json!({"speaker": "System", "startMs": 0, "endMs": 4000, "text": "[Noise]"}),
                    json!({"speaker": "Mic", "startMs": 4000, "endMs": 7000, "text": "[Inaudible]"}),
                ],
                vec![json!({"speaker": "System", "startMs": 0, "endMs": 1000, "text": "\t\n  "})],
                vec![json!({"speaker": "System", "startMs": 0, "endMs": 6000, "text": "(static)"})],
                vec![json!({"speaker": "Mic", "startMs": 0, "endMs": 2500, "text": "[Silence] [Music]"})],
                vec![json!({"speaker": "System", "startMs": 0, "endMs": 9500, "text": "(inaudible)"})],
                vec![json!({"speaker": "Mic", "startMs": 0, "endMs": 1500, "text": "---"})],
            ];
            let segments = variants[k % variants.len()].clone();
            let chunks = clean_and_chunk_segments(&segments, 256, 32);
            EvalSample {
                id: format!("{split_tag}_nonspeech_{idx}"),
                split,
                truth: GroundTruth::NonSpeech,
                category: cat,
                title_hint: None,
                segments,
                chunks,
            }
        }
        _ => unreachable!(),
    }
}

fn build_dataset(seeds: &[ProjectSeed]) -> Vec<EvalSample> {
    let mut rng = Rng::new(2026_12_24_0040);
    let mut all = Vec::new();

    // Train/History split: 13 per project = 156 labeled transcripts (used ONLY for historical centroids)
    let train_cats = [
        Category::StandardEnglish,
        Category::StandardEnglish,
        Category::StandardEnglish,
        Category::IndianEnglish,
        Category::IndianEnglish,
        Category::HinglishLatin,
        Category::HinglishLatin,
        Category::HinglishDevanagari,
        Category::HinglishDevanagari,
        Category::AsrTypos,
        Category::SemanticParaphrase,
        Category::SemanticParaphrase,
        Category::LongLateClue,
    ];
    for s in seeds {
        for (i, &cat) in train_cats.iter().enumerate() {
            all.push(generate_project_sample(&mut rng, s, Split::Train, cat, i));
        }
    }

    // Dev split: 8 per project (96) + 10 competing + 10 unknown + 4 non-speech = 120 transcripts
    let dev_cats = [
        Category::StandardEnglish,
        Category::StandardEnglish,
        Category::IndianEnglish,
        Category::HinglishLatin,
        Category::HinglishDevanagari,
        Category::AsrTypos,
        Category::SemanticParaphrase,
        Category::LongLateClue,
    ];
    for s in seeds {
        for (i, &cat) in dev_cats.iter().enumerate() {
            all.push(generate_project_sample(&mut rng, s, Split::Dev, cat, i));
        }
    }
    for i in 0..10 {
        all.push(generate_special_sample(&mut rng, seeds, Split::Dev, Category::CompetingProjects, i));
    }
    for i in 0..10 {
        all.push(generate_special_sample(&mut rng, seeds, Split::Dev, Category::UnknownUnrelated, i));
    }
    for i in 0..4 {
        all.push(generate_special_sample(&mut rng, seeds, Split::Dev, Category::NonSpeechCorrupt, i));
    }

    // Held-out Test split: 18 per project (216) + 18 competing + 22 unknown + 8 non-speech = 264 transcripts
    // Total = 156 + 120 + 264 = 540 transcripts (>= 500)
    let test_cats = [
        Category::StandardEnglish,
        Category::StandardEnglish,
        Category::StandardEnglish,
        Category::StandardEnglish,
        Category::StandardEnglish,
        Category::IndianEnglish,
        Category::IndianEnglish,
        Category::IndianEnglish,
        Category::HinglishLatin,
        Category::HinglishLatin,
        Category::HinglishLatin,
        Category::HinglishDevanagari,
        Category::HinglishDevanagari,
        Category::AsrTypos,
        Category::AsrTypos,
        Category::SemanticParaphrase,
        Category::SemanticParaphrase,
        Category::LongLateClue,
    ];
    for s in seeds {
        for (i, &cat) in test_cats.iter().enumerate() {
            all.push(generate_project_sample(&mut rng, s, Split::Test, cat, i));
        }
    }
    for i in 0..18 {
        all.push(generate_special_sample(&mut rng, seeds, Split::Test, Category::CompetingProjects, i));
    }
    for i in 0..22 {
        all.push(generate_special_sample(&mut rng, seeds, Split::Test, Category::UnknownUnrelated, i));
    }
    for i in 0..8 {
        all.push(generate_special_sample(&mut rng, seeds, Split::Test, Category::NonSpeechCorrupt, i));
    }

    all
}

// ---------- Precomputed Features & Evaluation ----------

#[allow(dead_code)]
struct PrecomputedModel {
    model_id: String,
    cold_start_ms: f64,
    disk_mb: f64,
    peak_ram_mb: f64,
    latency_mean_ms: f64,
    latency_median_ms: f64,
    latency_p95_ms: f64,
    // sample index -> project_id -> semantic score
    sem_scores: Vec<HashMap<i64, f64>>,
    // sample index -> project_id -> historical centroid score (computed strictly from Train split)
    hist_scores: Vec<HashMap<i64, f64>>,
}

fn dir_size_mb(dir: &Path) -> f64 {
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            if let Ok(m) = e.metadata() {
                if m.is_file() {
                    total += m.len();
                }
            }
        }
    }
    (total as f64) / (1024.0 * 1024.0)
}

#[repr(C)]
#[allow(non_snake_case)]
struct ProcessMemoryCounters {
    cb: u32,
    PageFaultCount: u32,
    PeakWorkingSetSize: usize,
    WorkingSetSize: usize,
    QuotaPeakPagedPoolUsage: usize,
    QuotaPagedPoolUsage: usize,
    QuotaPeakNonPagedPoolUsage: usize,
    QuotaNonPagedPoolUsage: usize,
    PagefileUsage: usize,
    PeakPagefileUsage: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn K32GetProcessMemoryInfo(
        process: *mut std::ffi::c_void,
        ppsmemCounters: *mut ProcessMemoryCounters,
        cb: u32,
    ) -> i32;
}

fn current_process_ram_mb() -> f64 {
    let mut counters = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        PageFaultCount: 0,
        PeakWorkingSetSize: 0,
        WorkingSetSize: 0,
        QuotaPeakPagedPoolUsage: 0,
        QuotaPagedPoolUsage: 0,
        QuotaPeakNonPagedPoolUsage: 0,
        QuotaNonPagedPoolUsage: 0,
        PagefileUsage: 0,
        PeakPagefileUsage: 0,
    };
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters as *mut ProcessMemoryCounters,
            counters.cb,
        )
    };
    if ok != 0 {
        (counters.WorkingSetSize as f64) / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

fn sample_chunks_strided(chunks: &[TranscriptChunk], max_chunks: usize) -> Vec<String> {
    if chunks.len() <= max_chunks {
        chunks.iter().map(|c| c.text.clone()).collect()
    } else {
        let last = chunks.len() - 1;
        (0..max_chunks)
            .map(|i| chunks[(i * last) / (max_chunks - 1)].text.clone())
            .collect()
    }
}

fn precompute_onnx_model(
    model_id: &str,
    model_dir: &Path,
    ort_dll: &Path,
    projects: &[ProjectRecord],
    samples: &[EvalSample],
) -> Result<PrecomputedModel> {
    let disk_mb = dir_size_mb(model_dir);
    let provider = FastEmbedOnnxProvider::new(model_id, model_dir.to_path_buf(), ort_dll.to_path_buf(), 2)?;
    let dims = provider.descriptor().dims;

    let proto_texts: Vec<String> = projects.iter().map(build_project_prototype_text).collect();
    let t_load = Instant::now();
    let proto_vecs = provider.embed_batch(EmbedTask::Passage, &proto_texts)?;
    let cold_start_ms = t_load.elapsed().as_secs_f64() * 1000.0;
    let mut peak_ram_mb = current_process_ram_mb();

    let mut doc_vecs: Vec<Option<Vec<f32>>> = Vec::with_capacity(samples.len());
    let mut sem_scores: Vec<HashMap<i64, f64>> = Vec::with_capacity(samples.len());
    let mut latencies_ms: Vec<f64> = Vec::new();

    for (idx, s) in samples.iter().enumerate() {
        if s.chunks.is_empty() {
            doc_vecs.push(None);
            sem_scores.push(HashMap::new());
            continue;
        }
        let q_texts = sample_chunks_strided(&s.chunks, 24);
        let t0 = Instant::now();
        let q_vecs = provider.embed_batch(EmbedTask::Query, &q_texts)?;
        let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
        if s.split == Split::Test {
            latencies_ms.push(elapsed);
        }
        let doc_vec = average_and_normalize(&q_vecs, dims)?;

        let mut map = HashMap::new();
        for (proj, pvec) in projects.iter().zip(proto_vecs.iter()) {
            let max_c = q_vecs
                .iter()
                .map(|qv| cosine_similarity(qv, pvec))
                .fold(0.0f64, f64::max);
            let d_sim = cosine_similarity(&doc_vec, pvec);
            map.insert(proj.id, (0.65 * d_sim + 0.35 * max_c).clamp(0.0, 1.0));
        }
        doc_vecs.push(Some(doc_vec));
        sem_scores.push(map);

        if idx % 100 == 0 {
            peak_ram_mb = peak_ram_mb.max(current_process_ram_mb());
        }
    }

    // Build historical centroids STRICTLY from Split::Train (zero leakage into Dev/Test)
    let mut train_by_proj: HashMap<i64, Vec<Vec<f32>>> = HashMap::new();
    for (s, dv) in samples.iter().zip(doc_vecs.iter()) {
        if s.split == Split::Train {
            if let (GroundTruth::Project(pid), Some(v)) = (s.truth, dv) {
                train_by_proj.entry(pid).or_default().push(v.clone());
            }
        }
    }
    let mut centroids: HashMap<i64, Vec<f32>> = HashMap::new();
    for (pid, vecs) in train_by_proj {
        if let Ok(c) = average_and_normalize(&vecs, dims) {
            centroids.insert(pid, c);
        }
    }

    let mut hist_scores: Vec<HashMap<i64, f64>> = Vec::with_capacity(samples.len());
    for dv in &doc_vecs {
        let mut map = HashMap::new();
        if let Some(v) = dv {
            for (&pid, c) in &centroids {
                map.insert(pid, cosine_similarity(v, c).clamp(0.0, 1.0));
            }
        }
        hist_scores.push(map);
    }

    peak_ram_mb = peak_ram_mb.max(current_process_ram_mb());
    provider.unload();

    latencies_ms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let latency_mean_ms = if latencies_ms.is_empty() {
        0.0
    } else {
        latencies_ms.iter().sum::<f64>() / latencies_ms.len() as f64
    };
    let latency_median_ms = if latencies_ms.is_empty() {
        0.0
    } else {
        latencies_ms[latencies_ms.len() / 2]
    };
    let latency_p95_ms = if latencies_ms.is_empty() {
        0.0
    } else {
        latencies_ms[((latencies_ms.len() as f64) * 0.95) as usize % latencies_ms.len()]
    };

    Ok(PrecomputedModel {
        model_id: model_id.to_string(),
        cold_start_ms,
        disk_mb,
        peak_ram_mb,
        latency_mean_ms,
        latency_median_ms,
        latency_p95_ms,
        sem_scores,
        hist_scores,
    })
}

#[derive(Clone, Debug, Default, Serialize)]
struct EvalMetrics {
    strategy: String,
    split_total: usize,
    known_total: usize,
    top1_correct: usize,
    top3_correct: usize,
    top1_acc: f64,
    top3_acc: f64,
    proposed_or_auto_tp: usize,
    proposed_or_auto_fp: usize,
    proposed_or_auto_fn: usize,
    precision: f64,
    recall: f64,
    f1: f64,
    auto_decisions: usize,
    auto_correct: usize,
    auto_precision: f64,
    auto_coverage: f64,
    auto_coverage_overall: f64,
    safety_violations: usize,
    unknown_total: usize,
    unknown_rejected: usize,
    unknown_rejection_rate: f64,
    passes_auto_file_gate: bool,
    category_top1: HashMap<String, String>,
}

fn evaluate_split(
    strategy: &str,
    samples: &[EvalSample],
    lex_all: &[Vec<LexicalScore>],
    model: Option<&PrecomputedModel>,
    use_sem: bool,
    use_hist: bool,
    weights: [f64; 3],
    thresholds: &Thresholds,
    split: Split,
) -> EvalMetrics {
    let mut m = EvalMetrics {
        strategy: strategy.to_string(),
        ..Default::default()
    };
    let mut cat_counts: HashMap<String, (usize, usize)> = HashMap::new();

    for (idx, s) in samples.iter().enumerate() {
        if s.split != split {
            continue;
        }
        m.split_total += 1;
        let lex = &lex_all[idx];
        let decision = if s.chunks.is_empty() {
            meeting_assistant::classification::ClassificationDecision {
                outcome: ClassificationOutcome::Unassigned,
                selected_project_id: None,
                candidates: Vec::new(),
                conflict_detected: false,
                reason_codes: vec!["non_speech".into()],
            }
        } else {
            let sem_vec: Option<Vec<f64>> = if use_sem {
                model.map(|pm| {
                    lex.iter()
                        .map(|l| pm.sem_scores[idx].get(&l.project_id).copied().unwrap_or(0.0))
                        .collect()
                })
            } else {
                None
            };
            let hist_vec: Option<Vec<f64>> = if use_hist {
                model.map(|pm| {
                    lex.iter()
                        .map(|l| pm.hist_scores[idx].get(&l.project_id).copied().unwrap_or(0.0))
                        .collect()
                })
            } else {
                None
            };
            combine_hybrid_scores(
                lex,
                sem_vec.as_deref(),
                hist_vec.as_deref(),
                weights,
                thresholds,
            )
        };

        let cat_key = format!("{:?}", s.category);
        let entry = cat_counts.entry(cat_key).or_insert((0, 0));
        entry.1 += 1;

        match s.truth {
            GroundTruth::Project(true_pid) => {
                m.known_total += 1;
                let top1_pid = decision.candidates.first().map(|c| c.project_id);
                if top1_pid == Some(true_pid) {
                    m.top1_correct += 1;
                    entry.0 += 1;
                }
                if decision
                    .candidates
                    .iter()
                    .take(3)
                    .any(|c| c.project_id == true_pid)
                {
                    m.top3_correct += 1;
                }

                match decision.outcome {
                    ClassificationOutcome::AutoAssigned => {
                        m.auto_decisions += 1;
                        if decision.selected_project_id == Some(true_pid) {
                            m.auto_correct += 1;
                            m.proposed_or_auto_tp += 1;
                        } else {
                            m.safety_violations += 1;
                            m.proposed_or_auto_fp += 1;
                        }
                    }
                    ClassificationOutcome::Proposed => {
                        if decision.selected_project_id == Some(true_pid) {
                            m.proposed_or_auto_tp += 1;
                        } else {
                            m.proposed_or_auto_fp += 1;
                        }
                    }
                    ClassificationOutcome::NeedsReview | ClassificationOutcome::Unassigned => {
                        m.proposed_or_auto_fn += 1;
                    }
                }
            }
            GroundTruth::Ambiguous => {
                if decision.outcome == ClassificationOutcome::AutoAssigned {
                    m.safety_violations += 1;
                } else {
                    entry.0 += 1;
                }
            }
            GroundTruth::Unknown => {
                m.unknown_total += 1;
                if decision.outcome == ClassificationOutcome::AutoAssigned {
                    m.safety_violations += 1;
                    m.proposed_or_auto_fp += 1;
                } else if decision.outcome == ClassificationOutcome::Proposed {
                    m.proposed_or_auto_fp += 1;
                } else {
                    m.unknown_rejected += 1;
                    entry.0 += 1;
                }
            }
            GroundTruth::NonSpeech => {
                m.unknown_total += 1;
                if decision.outcome != ClassificationOutcome::Unassigned {
                    m.safety_violations += 1;
                } else {
                    m.unknown_rejected += 1;
                    entry.0 += 1;
                }
            }
        }
    }

    m.top1_acc = if m.known_total > 0 {
        m.top1_correct as f64 / m.known_total as f64
    } else {
        0.0
    };
    m.top3_acc = if m.known_total > 0 {
        m.top3_correct as f64 / m.known_total as f64
    } else {
        0.0
    };
    m.precision = if m.proposed_or_auto_tp + m.proposed_or_auto_fp > 0 {
        m.proposed_or_auto_tp as f64 / (m.proposed_or_auto_tp + m.proposed_or_auto_fp) as f64
    } else {
        0.0
    };
    m.recall = if m.known_total > 0 {
        m.proposed_or_auto_tp as f64 / m.known_total as f64
    } else {
        0.0
    };
    m.f1 = if m.precision + m.recall > 0.0 {
        2.0 * m.precision * m.recall / (m.precision + m.recall)
    } else {
        0.0
    };
    m.auto_precision = if m.auto_decisions > 0 {
        m.auto_correct as f64 / m.auto_decisions as f64
    } else {
        0.0
    };
    m.auto_coverage = if m.known_total > 0 {
        m.auto_decisions as f64 / m.known_total as f64
    } else {
        0.0
    };
    m.auto_coverage_overall = if m.split_total > 0 {
        m.auto_decisions as f64 / m.split_total as f64
    } else {
        0.0
    };
    m.unknown_rejection_rate = if m.unknown_total > 0 {
        m.unknown_rejected as f64 / m.unknown_total as f64
    } else {
        0.0
    };
    // Strict Gate: >= 98% precision, >= 50% coverage, >= 100 auto decisions, 0 safety violations
    m.passes_auto_file_gate = m.auto_decisions >= 100
        && m.auto_precision >= 0.98
        && m.auto_coverage >= 0.50
        && m.safety_violations == 0;

    for (k, (ok, tot)) in cat_counts {
        m.category_top1.insert(k, format!("{ok}/{tot} ({:.1}%)", (ok as f64 / tot.max(1) as f64) * 100.0));
    }
    m
}

fn calibrate_on_dev(
    samples: &[EvalSample],
    lex_all: &[Vec<LexicalScore>],
    model: &PrecomputedModel,
    use_hist: bool,
) -> ([f64; 3], Thresholds) {
    let weight_grid: Vec<[f64; 3]> = if use_hist {
        vec![
            [0.50, 0.30, 0.20],
            [0.45, 0.35, 0.20],
            [0.40, 0.35, 0.25],
            [0.55, 0.25, 0.20],
            [0.35, 0.40, 0.25],
        ]
    } else {
        vec![
            [0.60, 0.40, 0.0],
            [0.55, 0.45, 0.0],
            [0.50, 0.50, 0.0],
            [0.65, 0.35, 0.0],
        ]
    };
    let auto_mins = [0.68, 0.72, 0.75, 0.78, 0.82];
    let auto_margins = [0.12, 0.15, 0.18, 0.22];

    let mut best_w = weight_grid[0];
    let mut best_t = Thresholds {
        allow_auto_file: true,
        ..Thresholds::default()
    };
    let mut best_score = -1.0f64;

    for &w in &weight_grid {
        for &amin in &auto_mins {
            for &amarg in &auto_margins {
                let t = Thresholds {
                    needs_review_min: 0.30,
                    proposed_min: 0.48,
                    auto_file_min: amin,
                    auto_file_margin: amarg,
                    min_margin: 0.10,
                    allow_auto_file: true,
                };
                let dev = evaluate_split(
                    "dev_probe",
                    samples,
                    lex_all,
                    Some(model),
                    true,
                    use_hist,
                    w,
                    &t,
                    Split::Dev,
                );
                // Strictly require 0 safety violations on Dev before considering coverage
                if dev.safety_violations == 0 && dev.auto_precision >= 0.99 {
                    let obj = dev.auto_coverage + 0.25 * dev.f1 + 0.10 * dev.unknown_rejection_rate;
                    if obj > best_score {
                        best_score = obj;
                        best_w = w;
                        best_t = t;
                    }
                }
            }
        }
    }
    (best_w, best_t)
}

#[derive(Clone, Serialize)]
struct ModelBenchSummary {
    model_id: String,
    cold_start_ms: f64,
    disk_mb: f64,
    peak_ram_mb: f64,
    latency_mean_ms: f64,
    latency_median_ms: f64,
    latency_p95_ms: f64,
    calibrated_weights_hybrid: [f64; 3],
    calibrated_thresholds_hybrid: Thresholds,
    calibrated_weights_hybrid_hist: [f64; 3],
    calibrated_thresholds_hybrid_hist: Thresholds,
    semantic_only: EvalMetrics,
    hybrid: EvalMetrics,
    hybrid_history: EvalMetrics,
}

#[derive(Serialize)]
struct FullBenchmarkReport {
    seed: u64,
    total_transcripts: usize,
    train_count: usize,
    dev_count: usize,
    test_count: usize,
    project_count: usize,
    duplicate_transcript_count: usize,
    long_late_clue_min_chunks: usize,
    long_late_clue_max_chunks: usize,
    long_late_clue_min_duration_ms: u64,
    lexical_only: EvalMetrics,
    models: Vec<ModelBenchSummary>,
}

fn verify_dataset_integrity(samples: &[EvalSample]) -> Result<(usize, usize, usize, u64)> {
    use std::collections::HashSet;
    let mut seen: HashSet<String> = HashSet::new();
    let mut dupes = 0usize;
    let mut long_min_chunks = usize::MAX;
    let mut long_max_chunks = 0usize;
    let mut long_min_dur_ms = u64::MAX;

    for s in samples {
        if !s.chunks.is_empty() {
            let norm = s
                .chunks
                .iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            if !seen.insert(norm) {
                dupes += 1;
            }
        }
        if s.category == Category::LongLateClue {
            long_min_chunks = long_min_chunks.min(s.chunks.len());
            long_max_chunks = long_max_chunks.max(s.chunks.len());
            let dur = s
                .segments
                .last()
                .and_then(|seg| seg["endMs"].as_u64())
                .unwrap_or(0);
            long_min_dur_ms = long_min_dur_ms.min(dur);
        }
    }
    if dupes > 0 {
        bail!("Dataset integrity check failed: {dupes} duplicate non-empty transcripts detected");
    }
    if long_min_chunks <= 24 {
        bail!("Dataset integrity check failed: LongLateClue min chunks ({long_min_chunks}) must exceed 24");
    }
    if long_min_dur_ms < 3_600_000 {
        bail!("Dataset integrity check failed: LongLateClue min duration ({long_min_dur_ms} ms) must be >= 3,600,000 ms");
    }
    Ok((dupes, long_min_chunks, long_max_chunks, long_min_dur_ms))
}

fn run_benchmark(json_out: Option<&Path>, model_filter: Option<&[String]>) -> Result<()> {
    let models_root = eval_models_root();
    let ort_dll = eval_ort_dll_path();
    if !ort_dll.exists() {
        bail!("onnxruntime.dll not found at {}", ort_dll.display());
    }

    let seeds = project_seeds();
    let projects = build_project_records(&seeds);
    let samples = build_dataset(&seeds);
    let (duplicate_transcript_count, long_late_clue_min_chunks, long_late_clue_max_chunks, long_late_clue_min_duration_ms) =
        verify_dataset_integrity(&samples)?;
    let train_count = samples.iter().filter(|s| s.split == Split::Train).count();
    let dev_count = samples.iter().filter(|s| s.split == Split::Dev).count();
    let test_count = samples.iter().filter(|s| s.split == Split::Test).count();
    println!(
        "Dataset verified: total={} (train={}, dev={}, test={}), projects={}, dupes={}, long_chunks={}..{}, long_min_dur={:.1}m",
        samples.len(),
        train_count,
        dev_count,
        test_count,
        projects.len(),
        duplicate_transcript_count,
        long_late_clue_min_chunks,
        long_late_clue_max_chunks,
        (long_late_clue_min_duration_ms as f64) / 60_000.0
    );

    // Precompute lexical scores once for all samples
    let lex_all: Vec<Vec<LexicalScore>> = samples
        .iter()
        .map(|s| score_lexical(&s.chunks, s.title_hint.as_deref(), &projects))
        .collect();

    let lex_thresholds = Thresholds {
        allow_auto_file: true,
        auto_file_min: 0.78,
        auto_file_margin: 0.18,
        ..Thresholds::default()
    };
    let lexical_only = evaluate_split(
        "lexical-only",
        &samples,
        &lex_all,
        None,
        false,
        false,
        [1.0, 0.0, 0.0],
        &lex_thresholds,
        Split::Test,
    );
    println!(
        "[lexical-only] Top1={:.1}% Top3={:.1}% F1={:.1}% Auto={}/{} ({:.1}% cov, {:.1}% prec, safety_viol={}) UnkRej={:.1}%",
        lexical_only.top1_acc * 100.0,
        lexical_only.top3_acc * 100.0,
        lexical_only.f1 * 100.0,
        lexical_only.auto_correct,
        lexical_only.auto_decisions,
        lexical_only.auto_coverage * 100.0,
        lexical_only.auto_precision * 100.0,
        lexical_only.safety_violations,
        lexical_only.unknown_rejection_rate * 100.0,
    );

    let model_ids = [
        "bge-small-en-v1.5",
        "multilingual-e5-small",
        "multilingual-e5-base",
    ];
    let mut model_summaries = Vec::new();
    for mid in model_ids {
        if let Some(filter) = model_filter {
            if !filter.iter().any(|f| f == mid) {
                continue;
            }
        }
        let dir = models_root.join(mid);
        if !dir.join("model.onnx").exists() {
            println!("Skipping {mid}: model.onnx not found at {}", dir.display());
            continue;
        }
        println!("\n--- Evaluating ONNX model: {mid} ---");
        let pm = precompute_onnx_model(mid, &dir, &ort_dll, &projects, &samples)?;
        println!(
            "  cold_start={:.1}ms disk={:.1}MB peak_ram={:.1}MB test_latency mean={:.1}ms median={:.1}ms p95={:.1}ms",
            pm.cold_start_ms, pm.disk_mb, pm.peak_ram_mb, pm.latency_mean_ms, pm.latency_median_ms, pm.latency_p95_ms
        );

        let sem_t = Thresholds {
            needs_review_min: 0.55,
            proposed_min: 0.72,
            auto_file_min: 0.88,
            auto_file_margin: 0.10,
            min_margin: 0.04,
            allow_auto_file: true,
        };
        let semantic_only = evaluate_split(
            &format!("{mid}:semantic-only"),
            &samples,
            &lex_all,
            Some(&pm),
            true,
            false,
            [0.0, 1.0, 0.0],
            &sem_t,
            Split::Test,
        );

        let (w_hyb, t_hyb) = calibrate_on_dev(&samples, &lex_all, &pm, false);
        let hybrid = evaluate_split(
            &format!("{mid}:hybrid"),
            &samples,
            &lex_all,
            Some(&pm),
            true,
            false,
            w_hyb,
            &t_hyb,
            Split::Test,
        );

        let (w_hist, t_hist) = calibrate_on_dev(&samples, &lex_all, &pm, true);
        let hybrid_history = evaluate_split(
            &format!("{mid}:hybrid+history"),
            &samples,
            &lex_all,
            Some(&pm),
            true,
            true,
            w_hist,
            &t_hist,
            Split::Test,
        );

        for m in [&semantic_only, &hybrid, &hybrid_history] {
            println!(
                "  [{}] Top1={:.1}% Top3={:.1}% F1={:.1}% Auto={}/{} (known_cov={:.1}%, overall_cov={:.1}%, prec={:.1}%, viol={}) UnkRej={:.1}% GATE={}",
                m.strategy,
                m.top1_acc * 100.0,
                m.top3_acc * 100.0,
                m.f1 * 100.0,
                m.auto_correct,
                m.auto_decisions,
                m.auto_coverage * 100.0,
                m.auto_coverage_overall * 100.0,
                m.auto_precision * 100.0,
                m.safety_violations,
                m.unknown_rejection_rate * 100.0,
                if m.passes_auto_file_gate { "PASS" } else { "FAIL" }
            );
        }
        println!(
            "  calibrated hybrid weights={:?} auto_min={:.2} auto_margin={:.2} | hybrid+hist weights={:?} auto_min={:.2} auto_margin={:.2}",
            w_hyb, t_hyb.auto_file_min, t_hyb.auto_file_margin,
            w_hist, t_hist.auto_file_min, t_hist.auto_file_margin
        );

        model_summaries.push(ModelBenchSummary {
            model_id: mid.to_string(),
            cold_start_ms: pm.cold_start_ms,
            disk_mb: pm.disk_mb,
            peak_ram_mb: pm.peak_ram_mb,
            latency_mean_ms: pm.latency_mean_ms,
            latency_median_ms: pm.latency_median_ms,
            latency_p95_ms: pm.latency_p95_ms,
            calibrated_weights_hybrid: w_hyb,
            calibrated_thresholds_hybrid: t_hyb,
            calibrated_weights_hybrid_hist: w_hist,
            calibrated_thresholds_hybrid_hist: t_hist,
            semantic_only,
            hybrid,
            hybrid_history,
        });

        if let Some(path) = json_out {
            let partial = FullBenchmarkReport {
                seed: 2026_12_24_0040,
                total_transcripts: samples.len(),
                train_count,
                dev_count,
                test_count,
                project_count: projects.len(),
                duplicate_transcript_count,
                long_late_clue_min_chunks,
                long_late_clue_max_chunks,
                long_late_clue_min_duration_ms,
                lexical_only: lexical_only.clone(),
                models: model_summaries.clone(),
            };
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, serde_json::to_string_pretty(&partial)?)?;
        }
    }

    let report = FullBenchmarkReport {
        seed: 2026_12_24_0040,
        total_transcripts: samples.len(),
        train_count,
        dev_count,
        test_count,
        project_count: projects.len(),
        duplicate_transcript_count,
        long_late_clue_min_chunks,
        long_late_clue_max_chunks,
        long_late_clue_min_duration_ms,
        lexical_only,
        models: model_summaries,
    };

    if let Some(path) = json_out {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, serde_json::to_string_pretty(&report)?)?;
        println!("\nWrote benchmark JSON to {}", path.display());
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--fetch-models") {
        let ids: Vec<&str> = if args.len() > 2 && !args[2].starts_with("--") {
            args[2..].iter().map(|s| s.as_str()).collect()
        } else {
            vec![
                "bge-small-en-v1.5",
                "multilingual-e5-small",
                "multilingual-e5-base",
            ]
        };
        return fetch_models(&ids);
    }
    if args.iter().any(|a| a == "--run") {
        let out_path = args
            .windows(2)
            .find(|w| w[0] == "--json-out")
            .map(|w| PathBuf::from(&w[1]));
        let model_filter = args
            .windows(2)
            .find(|w| w[0] == "--models")
            .map(|w| {
                w[1].split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            });
        return run_benchmark(out_path.as_deref(), model_filter.as_deref());
    }
    bail!("Usage: classification_eval --fetch-models [model_id ...] | --run [--models <m1,m2>] [--json-out <path>]");
}
