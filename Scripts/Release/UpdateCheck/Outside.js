"use strict";

/**
 * What OneUptime reaches outside of itself with credentials it keeps
 * encrypted: a website that answers only a probe with its key, and a mail
 * server that takes mail only from who knows its password.
 */

const http = require("http");
const net = require("net");

// Answers 200 to a request with the header x-shop-key: `key`, and notes when in `visits`.
const openShop = async ({ port, key }) => {
  const visits = [];
  const shop = http.createServer((request, answer) => {
    const isRight = request.headers["x-shop-key"] === key;
    if (isRight) {
      visits.push(Date.now());
    }
    answer.statusCode = isRight ? 200 : 403;
    answer.end();
  });
  await new Promise((resolve, reject) => {
    shop.once("error", reject);
    shop.listen(port, resolve);
  });

  return {
    visits,
    close: () => {
      shop.close();
      shop.closeAllConnections();
    },
  };
};

const textOf = (base64) => {
  return Buffer.from(base64 || "", "base64").toString("utf8");
};

/*
 * Takes mail over SMTP from who signs in with `username` and `password`, and
 * keeps it in `letters`: { to, text }, each line break of the text a space.
 */
const openPostOffice = async ({ port, username, password }) => {
  const letters = [];
  const sockets = new Set();
  const office = net.createServer((socket) => {
    sockets.add(socket);
    let isSignedIn = false;
    let letter = { to: [], text: null };
    // What the next line is, where it is no command: the username or the password of AUTH LOGIN.
    let expected = [];
    const given = [];
    const say = (line) => {
      socket.write(`${line}\r\n`);
    };
    const signIn = (name, word) => {
      isSignedIn = name === username && word === password;
      say(isSignedIn ? "235 welcome" : "535 wrong password");
    };
    const take = (line) => {
      if (letter.text !== null) {
        if (line === ".") {
          letters.push({ to: letter.to, text: letter.text });
          letter = { to: [], text: null };
          return say("250 taken");
        }
        letter.text += `${line.trim()} `;
        return undefined;
      }
      if (expected.length > 0) {
        given.push(textOf(line));
        expected.shift();
        return expected.length > 0
          ? say(`334 ${expected[0]}`)
          : signIn(...given.splice(0));
      }
      const [command, ...words] = line.split(" ");
      switch (command.toUpperCase()) {
        case "EHLO":
          say("250-post office");
          return say("250 AUTH PLAIN LOGIN");
        case "AUTH": {
          if (words[0].toUpperCase() === "PLAIN" && words[1]) {
            const [, name, word] = textOf(words[1]).split("\0");
            return signIn(name, word);
          }
          expected = ["VXNlcm5hbWU6", "UGFzc3dvcmQ6"];
          if (words[1]) {
            given.push(textOf(words[1]));
            expected.shift();
          }
          return say(`334 ${expected[0]}`);
        }
        case "MAIL":
          return say(isSignedIn ? "250 go on" : "530 sign in first");
        case "RCPT":
          letter.to.push(/<(.*)>/.exec(line)[1]);
          return say("250 go on");
        case "DATA":
          letter.text = "";
          return say("354 go on");
        case "QUIT":
          say("221 bye");
          return socket.end();
        default:
          return say("250 fine");
      }
    };
    let unread = "";
    socket.setEncoding("utf8");
    socket.on("error", () => {});
    socket.on("data", (part) => {
      const lines = `${unread}${part}`.split("\r\n");
      unread = lines.pop();
      lines.forEach(take);
    });
    say("220 post office");
  });
  await new Promise((resolve, reject) => {
    office.once("error", reject);
    office.listen(port, resolve);
  });

  return {
    letters,
    close: () => {
      office.close();
      for (const socket of sockets) {
        socket.destroy();
      }
    },
  };
};

module.exports = { openPostOffice, openShop };
