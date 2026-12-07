use serde_json::json;

use super::*;

#[test]
fn offer_body_defaults_and_limits() {
    let o = Offer::from_body(&json!({"sessionId": "s1", "sessionDomain": "d", "offer": {"format": "SDP", "value": "v=0"}})).unwrap();
    assert_eq!(o.duration, Duration::from_secs(DEFAULT_SESSION_SECONDS));
    let o = Offer::from_body(&json!({"sessionId": "s1", "offer": {"value": "v=0"}, "sessionDuration": 600})).unwrap();
    assert_eq!(o.duration, Duration::from_secs(600));
    for bad in [
        json!({"offer": {"value": "v=0"}}),
        json!({"sessionId": "s1"}),
        json!({"sessionId": "s1", "offer": {"format": "JSON", "value": "v=0"}}),
        json!({"sessionId": "s1", "offer": {"value": "v=0"}, "sessionDuration": 0}),
        json!({"sessionId": "s1", "offer": {"value": "v=0"}, "sessionDuration": 3601}),
    ] {
        assert_eq!(Offer::from_body(&bad).unwrap_err().code, error_codes::INVALID_PARAMS, "{bad}");
    }
    let shared = json!({"sessionId": "s1", "offer": {"value": "v=0"}, "sessionMode": "SHARED"});
    assert_eq!(Offer::from_body(&shared).unwrap_err().code, error_codes::UNSUPPORTED);
}

#[test]
fn declares_receive_video_and_two_way_audio() {
    let c = rtc_configuration();
    assert_eq!(c["iceMode"], "FULL_OFFER");
    assert_eq!(c["supportedStreams"][0]["direction"], "RECVONLY");
    assert_eq!(c["supportedStreams"][1]["direction"], "SENDRECV");
}
