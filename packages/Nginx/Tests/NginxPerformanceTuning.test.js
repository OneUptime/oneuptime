"use strict";

const { describe, it } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const NGINX_DIR = path.resolve(__dirname, "..");
const nginxConf = fs.readFileSync(path.join(NGINX_DIR, "nginx.conf"), "utf8");
const defaultTemplate = fs.readFileSync(
  path.join(NGINX_DIR, "default.conf.template"),
  "utf8",
);

describe("Nginx CPU and memory tuning", () => {
  it("enables multi_accept, tcp_nopush, tcp_nodelay, keepalive_requests, client_body_buffer_size, and shared SSL session cache", () => {
    assert.match(nginxConf, /^\s*multi_accept\s+on;/m);
    assert.match(nginxConf, /^\s*tcp_nopush\s+on;/m);
    assert.match(nginxConf, /^\s*tcp_nodelay\s+on;/m);
    assert.match(nginxConf, /^\s*keepalive_requests\s+10000;/m);
    assert.match(nginxConf, /^\s*client_body_buffer_size\s+256k;/m);
    assert.match(nginxConf, /^\s*ssl_session_cache\s+shared:SSL:20m;/m);
    assert.match(nginxConf, /^\s*ssl_session_timeout\s+10m;/m);
  });

  it("uses compact proxy buffers across all three server blocks and omits unused fastcgi buffers", () => {
    const busyMatches = defaultTemplate.match(
      /^\s*proxy_busy_buffers_size\s+128k;/gm,
    );
    const buffersMatches = defaultTemplate.match(/^\s*proxy_buffers\s+8 64k;/gm);
    const sizeMatches = defaultTemplate.match(
      /^\s*proxy_buffer_size\s+64k;/gm,
    );

    assert.equal(busyMatches?.length, 3);
    assert.equal(buffersMatches?.length, 3);
    assert.equal(sizeMatches?.length, 3);
    assert.doesNotMatch(defaultTemplate, /\bfastcgi_buffer/);
  });
});
