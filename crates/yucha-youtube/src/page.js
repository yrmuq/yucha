// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

// Scan script data as text. No expression from a watch page is executed.
((html, player) => {
    const results = [];
    const controls = {b: "\b", f: "\f", n: "\n", r: "\r", t: "\t"};
    let remaining = 4194304;
    function add(kind, raw) {
        remaining -= raw.length;
        if (remaining < 0 || results.length >= 16) throw RangeError();
        results.push([kind, raw]);
    }

    function afterQuote(text, start) {
        const quote = text[start];
        let pos = start;
        while ((pos = text.indexOf(quote, pos + 1)) !== -1) {
            let back = pos;
            while (text[back - 1] === "\\") back--;
            if ((pos - back) % 2 === 0) return pos + 1;
        }
        return text.length;
    }

    // Decode one literal layer, including JS escapes not understood by JSON.parse.
    function literal(text, start, end) {
        if (end <= start + 1 || text[end - 1] !== text[start]) throw SyntaxError();
        const body = text.slice(start + 1, end - 1);
        if (/[\r\n]/.test(body)) throw SyntaxError();
        return body.replace(/\\(x[0-9a-f]{2}|u[0-9a-f]{4}|.)/gi, (_, escape) => {
            if (escape.length > 1 && (escape[0] === "x" || escape[0] === "u"))
                return String.fromCharCode(parseInt(escape.slice(1), 16));
            if ("'\"\\/".includes(escape)) return escape;
            if ("bfnrt".includes(escape)) return controls[escape];
            throw SyntaxError();
        });
    }

    function value(text, pos, kind) {
        const wrapper = /JSON\s*\.\s*parse\s*\(\s*/y;
        wrapper.lastIndex = pos;
        const wrapped = wrapper.test(text);
        if (wrapped) pos = wrapper.lastIndex;
        let end, raw;
        if (text[pos] === '"' || text[pos] === "'") {
            end = afterQuote(text, pos);
            raw = literal(text, pos, end);
            if (wrapped) {
                const closing = /\s*\)/y;
                closing.lastIndex = end;
                if (!closing.test(text)) throw SyntaxError();
                end = closing.lastIndex;
            }
        } else if (!wrapped && text[pos] === "{") {
            const braces = /[{}"]/g;
            braces.lastIndex = pos;
            let depth = 0, token;
            while ((token = braces.exec(text))) {
                if (token[0] === '"') braces.lastIndex = afterQuote(text, token.index);
                else if (token[0] === "{") depth++;
                else if (--depth === 0) break;
            }
            if (depth !== 0) throw SyntaxError();
            end = braces.lastIndex;
            raw = text.slice(pos, end);
        } else {
            return pos;
        }
        const boundary = /\s*(?:[;,}]|$)/y;
        boundary.lastIndex = end;
        if (!boundary.test(text)) throw SyntaxError();
        add(kind, raw);
        return end;
    }

    function scan(text) {
        // Most scripts (especially collection data) have no matching assignment.
        if (player) {
            if (!text.includes("ytInitialPlayerResponse") && !text.includes("ytplayer")
                && !text.includes("player_response")) return;
        } else if (!text.includes("ytInitialData")) return;
        const tokens = /["'`]|\/\/|\/\*|[\w$.]+/g;
        const assignment = /(?:(?:window\s*\.\s*)?(ytInitialPlayerResponse|ytInitialData|player_response|ytplayer\s*\.\s*(?:bootstrapPlayerResponse|config(?:\s*\.\s*args\s*\.\s*player_response)?))|window\s*\[\s*(["'])(ytInitialPlayerResponse|ytInitialData)\2\s*\])\s*=\s*/y;
        let token;
        while ((token = tokens.exec(text))) {
            const word = token[0];
            if (word === "//") {
                const newline = /[\r\n]/g;
                newline.lastIndex = tokens.lastIndex;
                if (!newline.test(text)) break;
                tokens.lastIndex = newline.lastIndex;
            } else if (word === "/*") {
                const end = text.indexOf("*/", tokens.lastIndex);
                if (end < 0) break;
                tokens.lastIndex = end + 2;
            } else if (word === '"' || word === "'" || word === "`") {
                tokens.lastIndex = afterQuote(text, token.index);
            } else {
                assignment.lastIndex = token.index;
                const match = assignment.exec(text);
                if (!match) continue;
                const key = (match[1] || match[3]).replace(/\s/g, "");
                if ((key === "ytInitialData") === player) continue;
                tokens.lastIndex = value(text, assignment.lastIndex,
                    key.endsWith("ytplayer.config") ? "config" : "data");
                if (!player && results.length) break;
            }
        }
    }

    if (!html.trimStart().startsWith("<")) scan(html);
    else {
        const open = /<!--|<script(?:\s[^>]*)?>/gi;
        const close = /<\/script\s*>/gi;
        let match;
        while ((match = open.exec(html))) {
            if (match[0] === "<!--") {
                const end = html.indexOf("-->", open.lastIndex);
                if (end < 0) break;
                open.lastIndex = end + 3;
                continue;
            }
            close.lastIndex = open.lastIndex;
            const last = close.exec(html);
            if (!last) break;
            const text = html.slice(open.lastIndex, last.index);
            open.lastIndex = close.lastIndex;
            const id = /\sid\s*=\s*["']([^"']+)["']/i.exec(match[0]);
            if (id && id[1] === (player ? "yt-initial-player-response" : "yt-initial-data"))
                add("data", text);
            else if (!/\stype\s*=\s*["']application\/json["']/i.test(match[0]))
                scan(text);
            if (!player && results.length) break;
        }
    }
    return results;
})
