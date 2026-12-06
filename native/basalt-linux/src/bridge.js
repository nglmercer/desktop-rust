export function parseBridgeUrl(value) {
  const input = value.trim()
  const match = input.match(/^https?:\/\/([^/#]+)\/?#token=([^&\s]+)/i)
  if (!match) return null
  const secure = input.toLowerCase().startsWith('https:')
  return {
    token: decodeURIComponent(match[2]),
    origin: `${secure ? 'https' : 'http'}://${match[1]}`,
    wsUrl: `${secure ? 'wss' : 'ws'}://${match[1]}/ws`,
  }
}

export class BridgeClient {
  constructor(bridge) {
    this.bridge = bridge
    this.socket = null
    this.ready = null
    this.pending = new Map()
    this.nextId = 1
    this.handshakeReject = null
  }

  connect() {
    if (this.ready) return this.ready
    this.ready = new Promise((resolve, reject) => {
      const socket = new WebSocket(this.bridge.wsUrl, null, {
        headers: { Origin: this.bridge.origin },
      })
      this.socket = socket
      this.handshakeReject = reject
      const timeout = setTimeout(() => {
        this.fail(new Error('Bridge handshake timed out'))
      }, 15000)
      socket.onopen = () => {
        socket.send(JSON.stringify({ token: this.bridge.token }))
      }
      socket.onerror = () => {
        this.fail(new Error('Could not connect to the Rust bridge'))
      }
      socket.onclose = event => {
        this.fail(
          new Error(
            event.code === 1008
              ? 'Bridge rejected the session token'
              : 'Bridge socket closed'
          )
        )
      }
      socket.onmessage = event => {
        let data
        try {
          data = JSON.parse(event.data)
        } catch {
          this.fail(new Error('Invalid bridge frame'))
          return
        }
        if (data.ready === true) {
          clearTimeout(timeout)
          this.handshakeReject = null
          resolve(data)
          return
        }
        if (typeof data.id !== 'number') return
        const entry = this.pending.get(data.id)
        if (!entry) return
        this.pending.delete(data.id)
        clearTimeout(entry.timeout)
        if (data.error !== undefined) {
          entry.reject(new Error(data.error))
        } else {
          entry.resolve(data.result)
        }
      }
    })
    return this.ready
  }

  request(method, params = {}) {
    return this.connect().then(
      () =>
        new Promise((resolve, reject) => {
          if (!this.socket || this.socket.readyState !== WebSocket.OPEN) {
            reject(new Error('Bridge socket is not open'))
            return
          }
          const id = this.nextId++
          const timeout = setTimeout(() => {
            this.pending.delete(id)
            reject(new Error(`${method} timed out`))
          }, 20000)
          this.pending.set(id, { resolve, reject, timeout })
          this.socket.send(
            JSON.stringify({
              ...params,
              id,
              method,
            })
          )
        })
    )
  }

  fail(error) {
    if (!this.ready) return
    const handshakeReject = this.handshakeReject
    this.handshakeReject = null
    handshakeReject?.(error)
    for (const entry of this.pending.values()) {
      clearTimeout(entry.timeout)
      entry.reject(error)
    }
    this.pending.clear()
    this.ready = null
    try {
      this.socket?.close()
    } catch {}
  }

  close() {
    try {
      this.socket?.close()
    } catch {}
    this.socket = null
    this.ready = null
    this.pending.clear()
  }
}
