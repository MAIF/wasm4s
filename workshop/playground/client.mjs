import net from 'node:net'
import { createDecoder, encodeFrame, HELLO, PING } from './frame.mjs';

const path = process.argv[2] ?? '/tmp/w.sock'

const socket = net.createConnection({ path })

socket.on('connect', () => {

    console.log(`connected to ${path}`);

    const helloBody = Buffer.alloc(2)
    helloBody.writeUInt16LE(1, 0)

    socket.write(encodeFrame(HELLO, helloBody))
    socket.write(encodeFrame(PING))
    
    socket.pause()
    setTimeout(() => socket.resume(), 200);
})

let chunks = 0;

const decode = createDecoder((kind, body) => {
    console.log(`<- type 0x${kind.toString(16).padStart(2, '0')}, body ${body.length} bytes`, body)
})

socket.on('data', (chunk) => {
    chunks += 1
    console.log(`data #${chunks}: ${chunk.length} bytes`);
    decode(chunk)
});

socket.on('end', () => console.log('worker closed its side'));
socket.on('close', () => console.log(`closed, ${chunks} data events`));
socket.on('error', (err) => console.error(`error: ${err.message}`));