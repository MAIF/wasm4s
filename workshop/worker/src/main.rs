mod cache;
mod wasm;

use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};

const PROTOCOL_VERSION: u16 = 1;
const MAX_FRAME_SIZE: u32 = 256 * 1024 * 1024;

const HELLO: u8 = 0x01;
const HELLO_OK: u8 = 0x02;
const PING: u8 = 0x50;
const PONG: u8 = 0x51;
const CALL: u8 = 0x10;
const NEED_MODULE: u8 = 0x22;
const MODULE: u8 = 0x23;
const RESULT: u8 = 0x30;

fn protocol_error(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

fn read_frame(stream: &mut UnixStream) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut len_buf = [0u8; 4];
    match stream.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }

    let len = u32::from_le_bytes(len_buf);
    if len > MAX_FRAME_SIZE {
        return Err(protocol_error(format!("bad frame length {len}")));
    }

    let mut kind = [0u8; 1];
    stream.read_exact(&mut kind)?;

    let mut body = vec![0u8; len as usize];
    stream.read_exact(&mut body)?;

    eprintln!("<- type 0x{:02x}, body {} bytes", kind[0], body.len());
    Ok(Some((kind[0], body)))
}

fn write_frame(stream: &mut UnixStream, kind: u8, body: &[u8]) -> io::Result<()> {
    let len = body.len() as u32;

    let mut frame = Vec::with_capacity(4 + 1 + body.len());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.push(kind);
    frame.extend_from_slice(body);

    eprintln!("-> type 0x{kind:02x}, body {} bytes", body.len());
    stream.write_all(&frame)
}

// fn echo(mut stream: UnixStream) -> std::io::Result<()> {
//     let mut buf = [0u8; 1024];

//     loop {
//         let n = stream.read(&mut buf)?;
//         if n == 0 {
//             return Ok(());
//         }

//         eprintln!("read {n} bytes: {:?}", &buf[..n]);
//         stream.write_all(&buf[..n])?;
//     }
// }

fn parse_hello(body: &[u8]) -> io::Result<u16> {
    let bytes: [u8; 2] = body
        .try_into()
        .map_err(|_| protocol_error("HELLO body must be 2 bytes".to_string()))?;
    Ok(u16::from_le_bytes(bytes))
}

fn serve(mut stream: UnixStream) -> io::Result<()> {
    let mut greeted = false;

    while let Some((kind, body)) = read_frame(&mut stream)? {
        match (kind, greeted) {
            (HELLO, false) => {
                let version = parse_hello(&body)?;
                if version != PROTOCOL_VERSION {
                    return Err(protocol_error(format!("unsupported protocol version {version}")));
                }
                write_frame(&mut stream, HELLO_OK, &PROTOCOL_VERSION.to_le_bytes())?;
                greeted = true;
            }
            (PING, true) => write_frame(&mut stream, PONG, &[])?,
            _ => return Err(protocol_error(format!("unexpected frame type 0x{kind:02x}"))),
        }
    }

    Ok(())
}

fn exit_when_parent_dies(socket_path: String) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 64];
        loop {
            match io::stdin().read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => continue,
            }
        }
        eprintln!("parent is gone, exiting");
        let _ = std::fs::remove_file(&socket_path);
        std::process::exit(0);
    });
}

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("Please provide a path to the file.");

    let _ = std::fs::remove_file(&path);

    let listener = match UnixListener::bind(&path) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("bind failed: {error}");
            return;
        }
    };

    exit_when_parent_dies(path.clone());

    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                eprintln!("connection opened");
                match serve(stream) {
                    Ok(()) => eprintln!("connection closed by peer"),
                    Err(error) => eprintln!("connection failed: {error}"),
                }
            }
            Err(error) => eprintln!("accept failed: {error}"),
        }
    }
}
