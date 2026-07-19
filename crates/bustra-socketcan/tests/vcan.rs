use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bustra_core::{Bus, CanFrame, CanId, Direction};
use bustra_socketcan::SocketCanBus;

#[tokio::test]
#[ignore = "requires a configured vcan0 interface"]
async fn sends_and_receives_on_vcan0() {
    let mut receiver = SocketCanBus::open("vcan0", false).expect("open vcan0 receiver");
    let sender = SocketCanBus::open("vcan0", false).expect("open vcan0 sender");
    let frame = CanFrame::data(
        0,
        "vcan0",
        Direction::Tx,
        CanId::Standard(0x5a5),
        vec![0x42, 0x55, 0x53],
        false,
    )
    .unwrap();

    let receive = async {
        tokio::time::timeout(Duration::from_secs(1), receiver.receive())
            .await
            .expect("receive timed out")
            .expect("receive test frame")
    };
    let delayed_send = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let send_started_ns = now_ns();
        sender.send(&frame).await.expect("send test frame");
        send_started_ns
    };
    let (received, send_started_ns) = tokio::join!(receive, delayed_send);

    assert_eq!(received.id, frame.id);
    assert_eq!(received.data, frame.data);
    assert_eq!(received.direction, Direction::Rx);
    assert!(
        received.timestamp_ns >= send_started_ns,
        "receive timestamp {} predates delayed send {send_started_ns}",
        received.timestamp_ns
    );
}

fn now_ns() -> i64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    i64::try_from(nanos).unwrap_or(i64::MAX)
}
