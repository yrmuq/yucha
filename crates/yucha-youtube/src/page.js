// Copyright (C) 2026 yrmuq
// SPDX-License-Identifier: GPL-3.0-or-later

// Equivalent assignment markers to yt-dlp's youtube/_base.py, with JSON.parse wrappers.
((html, player) => {
    const pattern = player
        ? /(?:\bwindow\s*\[\s*["']ytInitialPlayerResponse["']\s*\]|\bytInitialPlayerResponse)\s*=\s*/g
        : /(?:\bwindow\s*\[\s*["']ytInitialData["']\s*\]|\bytInitialData)\s*=\s*|<script\b[^>]*?\sid=["']yt-initial-data["'][^>]*>\s*/g;
    for (let i=0; i<16 && pattern.exec(html); i++) {
        const start = pattern.lastIndex;
        if (html[start] === "{") return html.slice(start, start + 4194304);
        if (html.startsWith("JSON.parse(", start)) {
            const text = html.slice(start+11, start+4194304);
            const arg = text.trimStart();
            if (arg[0] !== '"') continue;
            for (let j = 1; j < arg.length; j++) {
                if (arg[j] === "\\") j++;
                else if (arg[j] === '"') {
                    if (arg.slice(j+1).trimStart().startsWith(")"))
                        return JSON.parse(arg.slice(0, j+1));
                    break;
                }
            }
        }
    }
    return "";
})
