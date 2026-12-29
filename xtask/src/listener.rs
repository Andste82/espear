//! Plays an RTSP stream, just enough for the emulator test.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    time::Duration,
};

use anyhow::{ensure, Context, Result};

const TIMEOUT: Duration = Duration::from_secs(10);

/// Plays the stream and returns the samples of the given number of packets.
pub fn listen(address: SocketAddr, path: &str, packets: usize) -> Result<Vec<i16>> {
    let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    let mut stream = BufReader::new(stream);
    let url = format!("rtsp://{address}{path}");

    let description = request(&mut stream, "DESCRIBE", &url, "")?;
    let track = description
        .lines()
        .filter_map(|line| line.strip_prefix("a=control:"))
        .next_back()
        .context("the stream has no track")?;
    let track = if track.starts_with("rtsp://") {
        track.to_owned()
    } else {
        format!("{url}/{track}")
    };
    let answer = request(
        &mut stream,
        "SETUP",
        &track,
        "Transport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n",
    )?;
    let session = answer
        .lines()
        .find_map(|line| line.strip_prefix("Session:"))
        .and_then(|value| value.split(';').next())
        .context("the answer has no session")?
        .trim();
    request(
        &mut stream,
        "PLAY",
        &url,
        &format!("Session: {session}\r\n"),
    )?;

    let mut samples = Vec::new();
    for _ in 0..packets {
        samples.extend(next_packet(&mut stream)?);
    }
    Ok(samples)
}

/// Returns headers and body.
fn request(
    stream: &mut BufReader<TcpStream>,
    method: &str,
    url: &str,
    header: &str,
) -> Result<String> {
    let request = format!("{method} {url} RTSP/1.0\r\nCSeq: 1\r\n{header}\r\n");
    stream.get_mut().write_all(request.as_bytes())?;
    let mut answer = String::new();
    let mut body = 0;
    loop {
        let start = answer.len();
        ensure!(stream.read_line(&mut answer)? > 0, "connection closed");
        let line = answer[start..].trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(len) = line.strip_prefix("Content-Length:") {
            body = len.trim().parse()?;
        }
    }
    ensure!(answer.contains(" 200 "), "{method}: {answer}");
    let mut content = vec![0; body];
    stream.read_exact(&mut content)?;
    answer.push_str(&String::from_utf8(content)?);
    Ok(answer)
}

/// Samples of the next audio packet, skips the control packets in between.
fn next_packet(stream: &mut impl Read) -> Result<Vec<i16>> {
    const RTP_HEADER: usize = 12;
    loop {
        let mut head = [0; 4];
        stream.read_exact(&mut head)?;
        let [b'$', channel, high, low] = head else {
            anyhow::bail!("expected a packet, got {head:?}");
        };
        let mut packet = vec![0; usize::from(u16::from_be_bytes([high, low]))];
        stream.read_exact(&mut packet)?;
        if channel == 0 {
            let audio = packet.get(RTP_HEADER..).context("packet is too short")?;
            return Ok(audio
                .as_chunks()
                .0
                .iter()
                .map(|&sample| i16::from_be_bytes(sample))
                .collect());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_is_found_between_control_packets() {
        let mut data = b"$\x01\x00\x02xx$\x00\x00\x10".to_vec();
        data.extend([0; 12]);
        data.extend([0x01, 0x02, 0xff, 0xff]);
        assert_eq!(next_packet(&mut &data[..]).unwrap(), [0x0102, -1]);
        assert!(next_packet(&mut &b"RTSP/1.0"[..]).is_err());
    }
}
