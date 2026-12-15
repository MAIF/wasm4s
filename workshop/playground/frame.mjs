export const PROTOCOL_VERSION = 1;

export const HELLO = 0x01;
export const HELLO_OK = 0x02;
export const PING = 0x50;
export const PONG = 0x51;

export function encodeFrame(kind, body = Buffer.alloc(0)) {
    const frame = Buffer.alloc(4 + 1 + body.length);
    frame.writeUint32LE(body.length, 0);
    frame.writeUInt8(kind, 4);
    body.copy(frame, 5);
    return frame;
}

export function createDecoder(onFrame) {

    let pending = Buffer.alloc(0)

    return function push(chunk) {
        pending = Buffer.concat([pending, chunk])

        while (pending.length >= 5) {
            const len = pending.readUInt32LE(0)
            if (pending.length < 5 + len)
                break

            const kind = pending.readUInt8(4)
            const body = pending.subarray(5, 5 + len)
            pending = pending.subarray(5 + len)
            onFrame(kind, body)
        }
    }
}