use flashpoint_client::{Client, Error};
use serde_json::json;

#[test]
fn invalid_configuration() {
    assert!(Client::new(2880, "short").is_err());
    assert!(Client::new(0, &"a".repeat(32)).is_err());
}

#[test]
#[ignore = "started by protocol.py with an isolated runner"]
fn wire() {
    let port = std::env::var("FP_PORT").unwrap().parse().unwrap();
    let c = Client::from_env().unwrap();
    let wrong = Client::new(port, &"x".repeat(32)).unwrap();
    assert!(matches!(wrong.get_mission("rs"), Err(Error::Http(401))));
    assert!(matches!(
        c.get_mission("../waves"),
        Err(Error::InvalidInput)
    ));
    assert!(matches!(c.get_mission("rs"), Err(Error::Http(404))));
    let jobs = [json!({"id":"rs", "wasm":-7})];
    let wave = c.submit_wave(&jobs).unwrap();
    assert_eq!(wave["ok"], true);
    assert_eq!(wave["results"][0]["output"], 49);
    let receipt = c.get_mission("rs").unwrap();
    assert_eq!(receipt["result"], wave["results"][0]);
    assert_eq!(receipt["wave"], wave["wave"]);
    assert!(matches!(c.submit_wave(&jobs), Err(Error::Http(409))));
}
