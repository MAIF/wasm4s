import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import net from 'node:net'
import { setTimeout as sleep } from 'node:timers/promises';
import { createDecoder, encodeFrame, HELLO, HELLO_OK, PROTOCOL_VERSION } from './frame.mjs';

const WORKER_BIN = fileURLToPath(new URL('../worker/target/debug/workshop', import.meta.url));
const SOCKET_PATH = '/tmp/w.sock';

let restarts = 0

async function boot() {
    const child = startWorker()
    try {
        const socket = await waitForSocket(SOCKET_PATH)
        await handshake(socket)
        restarts = 0
        console.log('[supervisor] worker ready')
    } catch (err) {
        console.error(`[supervisor] worker not ready: ${err.message}`)
        child.kill()
    }
}

function scheduleRestart() {
    const delay = Math.min(100 * 2 ** restarts, 5000)
    restarts += 1
    console.log(`[supervisor] restarting in ${delay} ms`)
    setTimeout(boot, delay)
}

function connectOnce(path) {
    return new Promise((resolve, reject) => {
        const socket = net.createConnection({ path })
        socket.once('connect', () => resolve(socket))
        socket.once('error', reject)
    })
}

function handshake(socket) {
    return new Promise((resolve, reject) => {
        const decode = createDecoder((kind, body) => {
            if (kind !== HELLO_OK) {
                reject(new Error(`expected HELLO_OK, got type 0x${kind.toString(16)}`));
                return;
            }
            if (body.length !== 2) {
                reject(new Error(`HELLO_OK body must be 2 bytes, got ${body.length}`));
                return;
            }
            const version = body.readUInt16LE(0);
            if (version !== PROTOCOL_VERSION) {
                reject(new Error(`worker speaks protocol ${version}, expected ${PROTOCOL_VERSION}`));
                return;
            }
            resolve();
        });
        socket.on('data', decode);
        socket.once('close', () => reject(new Error('worker closed the connection during handshake')));

        const helloBody = Buffer.alloc(2);
        helloBody.writeUInt16LE(PROTOCOL_VERSION, 0);
        socket.write(encodeFrame(HELLO, helloBody));
    });
}

async function waitForSocket(path, timeoutMs = 2000) {
    const deadline = Date.now() + timeoutMs
    let attempts = 0

    while (true) {
        attempts += 1
        try {
            const socket = await connectOnce(path)
            console.log(`[supervisor] connected after ${attempts} attempts`)
            return socket
        } catch (err) {
            if (Date.now() > deadline)
                throw new Error(`worker not reachable after ${timeoutMs} ms: ${err.code}`)
        }
        await sleep(10)
    }
}

function startWorker() {
    const child = spawn(WORKER_BIN, [SOCKET_PATH], {
        stdio: ['pipe', 'inherit', 'inherit']
    })
    console.log(`[supervisor] worker started, pid ${child.pid}`)

    child.on('exit', (code, signal) => {
        console.log(`[supervisor] worker exited, code ${code}, signal ${signal}`);
        scheduleRestart()
    })

    child.on('error', (err) => {
        console.error(`[supervisor] cannot start worker: ${err.message}`)
    })

    return child
}

boot()