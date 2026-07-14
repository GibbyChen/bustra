use std::time::Duration;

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

    sender.send(&frame).await.expect("send test frame");
    let received = tokio::time::timeout(Duration::from_secs(1), receiver.receive())
        .await
        .expect("receive timed out")
        .expect("receive test frame");

    assert_eq!(received.id, frame.id);
    assert_eq!(received.data, frame.data);
    assert_eq!(received.direction, Direction::Rx);
}
