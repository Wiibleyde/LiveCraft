//! PTZ camera control over VISCA.

use std::net::UdpSocket;

/// Camera moves sent over VISCA, the common PTZ protocol on IP.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ptz {
    Move { pan: i8, tilt: i8 },
    Stop,
    ZoomIn,
    ZoomOut,
    ZoomStop,
    Home,
    Recall(u8),
    Store(u8),
}

pub fn visca_payload(cmd: Ptz) -> Vec<u8> {
    let (speed_p, speed_t) = (0x0c, 0x0a);
    match cmd {
        Ptz::Move { pan, tilt } => {
            let x = match pan {
                p if p < 0 => 0x01,
                p if p > 0 => 0x02,
                _ => 0x03,
            };
            let y = match tilt {
                t if t > 0 => 0x01,
                t if t < 0 => 0x02,
                _ => 0x03,
            };
            vec![0x81, 0x01, 0x06, 0x01, speed_p, speed_t, x, y, 0xff]
        }
        Ptz::Stop => vec![0x81, 0x01, 0x06, 0x01, speed_p, speed_t, 0x03, 0x03, 0xff],
        Ptz::ZoomIn => vec![0x81, 0x01, 0x04, 0x07, 0x25, 0xff],
        Ptz::ZoomOut => vec![0x81, 0x01, 0x04, 0x07, 0x35, 0xff],
        Ptz::ZoomStop => vec![0x81, 0x01, 0x04, 0x07, 0x00, 0xff],
        Ptz::Home => vec![0x81, 0x01, 0x06, 0x04, 0xff],
        Ptz::Recall(n) => vec![0x81, 0x01, 0x04, 0x3f, 0x02, n, 0xff],
        Ptz::Store(n) => vec![0x81, 0x01, 0x04, 0x3f, 0x01, n, 0xff],
    }
}

/// Wraps a command in the VISCA over IP header, on UDP port 52381.
pub fn visca_packet(seq: u32, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0x01, 0x00];
    p.extend((payload.len() as u16).to_be_bytes());
    p.extend(seq.to_be_bytes());
    p.extend_from_slice(payload);
    p
}

pub fn ptz_send(host: &str, seq: u32, cmd: Ptz) -> Result<(), String> {
    let host = host.trim();
    if host.is_empty() {
        return Err(t!("extras.ptz_missing_address").into());
    }
    let target = if host.contains(':') { host.to_string() } else { format!("{host}:52381") };
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    // UDP can lose a packet, and a lost Stop leaves the camera turning.
    let copies = if matches!(cmd, Ptz::Stop | Ptz::ZoomStop) { 3 } else { 1 };
    let packet = visca_packet(seq, &visca_payload(cmd));
    for _ in 0..copies {
        sock.send_to(&packet, &target).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ptz_packets_follow_the_protocol() {
        let p = visca_packet(7, &visca_payload(Ptz::Home));
        assert_eq!(&p[..4], &[0x01, 0x00, 0x00, 0x05]);
        assert_eq!(&p[4..8], &[0, 0, 0, 7]);
        assert_eq!(*p.last().unwrap(), 0xff);
        let left = visca_payload(Ptz::Move { pan: -1, tilt: 0 });
        assert_eq!(&left[6..8], &[0x01, 0x03]);
    }
}
