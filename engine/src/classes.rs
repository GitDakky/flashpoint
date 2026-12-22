//! Explicit intent routing. No implicit downgrade to a weaker sandbox.
use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Intent {
    id: String,
    class: Class,
    input: Value,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Class {
    Transformation,
    Financial,
    Classification,
    Code,
    CodingAgent,
    Protected,
    Process,
    Containerd,
}
impl Intent {
    fn resolve(self) -> Result<Mission> {
        let id = self.id;
        let input = self.input;
        let (key, data) = match self.class {
            Class::Process => ("process", input),
            Class::Containerd => ("containerd", input),
            Class::Financial => {
                ensure!(input.is_i64(), "expected integer minor units");
                ("wasm", input)
            }
            Class::Transformation => {
                ensure!(input.is_object(), "supply payload encoding");
                ("payload", input)
            }
            Class::Classification => {
                ensure!(input.is_string());
                ("broker", json!({"prompt":input}))
            }
            Class::Code => {
                ensure!(input.is_array());
                ("argv", input)
            }
            Class::CodingAgent => {
                ensure!(
                    input.is_string()
                        && input
                            .as_str()
                            .is_some_and(|s| !s.is_empty() && s.len() <= 8192)
                );
                ("argv", json!(["/opt/flashpoint/agent", "--mission", input]))
            }
            Class::Protected => {
                ensure!(input.is_object());
                ("microvm", input)
            }
        };
        Ok(serde_json::from_value(json!({"id":id,(key):data}))?)
    }
}
pub(crate) fn resolve(batch: Vec<Intent>) -> Result<Vec<Mission>> {
    batch.into_iter().map(Intent::resolve).collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classes_fail_closed() {
        for (c, input, kind) in [
            ("financial", json!(20), "wasm"),
            ("process", json!(["/bin/echo"]), "process"),
            ("containerd", json!(["/bin/echo"]), "containerd"),
            ("transformation", json!({"document":"hello"}), "payload"),
            ("classification", json!("doc"), "broker"),
            ("protected", json!({}), "microvm"),
            ("code", json!(["echo"]), "docker"),
            ("coding_agent", json!("task"), "docker"),
        ] {
            let intent: Intent =
                serde_json::from_value(json!({"class":c,"id":"a","input":input})).unwrap();
            assert_eq!(intent.resolve().unwrap().kind(), kind);
        }
        assert!(
            serde_json::from_value::<Intent>(
                json!({"id":"t","class":"protected","input":{},"argv":["echo"]})
            )
            .is_err()
        );
    }
}
