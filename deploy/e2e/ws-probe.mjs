// WebSocket probe for deploy/e2e.sh. It runs with the Node 22 of the workspace image.
// It connects to the client WebSocket of Perry with a session cookie, subscribes to
// one session, asks for a replay and waits for the `agent_settled` event of pi.
//
// Environment: PROBE_URL (wss://...), PROBE_COOKIE, PROBE_ORIGIN, PROBE_SESSION,
// PROBE_TIMEOUT_MS (default 30000). Exit code 0 when the event arrived.
const url = process.env.PROBE_URL;
const session = process.env.PROBE_SESSION;
const timeoutMs = Number(process.env.PROBE_TIMEOUT_MS || 30000);
const ws = new WebSocket(url, {
  headers: { Cookie: process.env.PROBE_COOKIE, Origin: process.env.PROBE_ORIGIN },
});
const seen = [];
const timer = setTimeout(() => {
  console.error(`timeout after ${timeoutMs} ms. Event types so far: ${seen.join(",")}`);
  process.exit(2);
}, timeoutMs);
ws.addEventListener("open", () => {
  ws.send(JSON.stringify({ type: "subscribe", topics: [`session:${session}`] }));
  ws.send(JSON.stringify({ type: "resync", session_id: session, last_seq: 0 }));
});
ws.addEventListener("message", (m) => {
  const msg = JSON.parse(m.data);
  if (msg.type === "session_event") {
    seen.push(msg.event?.type ?? "?");
    if (msg.event?.type === "agent_settled") {
      clearTimeout(timer);
      console.log(`events: ${seen.join(",")}`);
      ws.close();
      process.exit(0);
    }
  } else if (msg.type === "error") {
    console.error(`server error: ${msg.code} ${msg.message}`);
  }
});
ws.addEventListener("error", (e) => {
  console.error(`websocket error: ${e.message ?? e.type}`);
  process.exit(3);
});
