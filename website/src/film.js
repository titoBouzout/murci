// Safari plays only what is served in parts, and files alone are served whole.
export default {
  async fetch(request, env) {
    const whole = await env.ASSETS.fetch(request);
    if (request.method !== "GET" || whole.status !== 200) return whole;
    const headers = new Headers(whole.headers);
    headers.set("Accept-Ranges", "bytes");
    const asked = /^bytes=(\d*)-(\d*)$/.exec(request.headers.get("Range") ?? "");
    const known = request.headers.get("If-Range");
    if (!asked || asked[0] === "bytes=-" || (known && known !== headers.get("ETag"))) {
      return new Response(whole.body, { headers });
    }
    const bytes = await whole.arrayBuffer();
    const size = bytes.byteLength;
    const [, first, last] = asked;
    const start = first ? Number(first) : Math.max(size - Number(last), 0);
    const end = first && last ? Math.min(Number(last), size - 1) : size - 1;
    if (start > end) {
      headers.set("Content-Range", `bytes */${size}`);
      headers.delete("Content-Length");
      return new Response(null, { status: 416, headers });
    }
    headers.set("Content-Range", `bytes ${start}-${end}/${size}`);
    headers.set("Content-Length", String(end - start + 1));
    return new Response(bytes.slice(start, end + 1), { status: 206, headers });
  },
};
