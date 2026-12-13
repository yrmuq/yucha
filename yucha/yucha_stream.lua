-- Pre-load hook for yucha: serve pre-resolved / local-Range-proxied YouTube streams
-- directly from yucha's in-process resolver before ytdl_hook spawns a cold subprocess.
local utils = require 'mp.utils'
local msg = require 'mp.msg'
local options = require 'mp.options'

local opts = {
    port = "",
}
options.read_options(opts, "yucha_stream")

local function is_youtube(url)
    if not url:find("^https?://") then
        return false
    end
    local host = url:match("^https?://([^/:?#]+)")
    if not host then
        return false
    end
    host = host:lower()
    return host == "youtu.be"
        or host == "youtube.com"
        or host == "www.youtube.com"
        or host == "m.youtube.com"
        or host == "music.youtube.com"
end

local function resolve_port()
    options.read_options(opts, "yucha_stream")
    if opts.port ~= nil and tostring(opts.port) ~= "" and tostring(opts.port) ~= "0" then
        return tostring(opts.port)
    end
    local prop = mp.get_property("user-data/yucha/proxy-port", "")
    if prop ~= "" and prop ~= "0" then
        return prop
    end
    return ""
end

local function fetch_resolved(url)
    local raw = mp.get_property("user-data/yucha/resolved", "")
    if raw ~= "" then
        local data = utils.parse_json(raw)
        if type(data) == "table" and data.url == url then
            mp.del_property("user-data/yucha/resolved")
            msg.info("yucha_stream: resolved cache hit")
            return data
        end
    end

    local port = resolve_port()
    if port == "" then
        msg.warn("yucha_stream: no proxy-port configured, falling back to ytdl_hook")
        return nil
    end

    local endpoint = "http://127.0.0.1:" .. port .. "/resolve?url="
    local encoded = url:gsub("([^%w%-_%.~])", function(c)
        return string.format("%%%02X", string.byte(c))
    end)
    local target = endpoint .. encoded
    msg.info("yucha_stream: querying " .. endpoint)
    local res = mp.command_native({
        _name = "subprocess",
        args = {"curl", "--noproxy", "*", "-fsS", "--max-time", "45", target},
        capture_stdout = true,
        capture_stderr = true,
    })
    if not res or res.status ~= 0 or not res.stdout or res.stdout == "" then
        msg.warn("yucha_stream: curl failed status=" .. tostring(res and res.status) .. " err=" .. tostring(res and res.stderr))
        res = mp.command_native({
            _name = "subprocess",
            args = {"wget", "--no-proxy", "-qO-", "-T", "45", target},
            capture_stdout = true,
            capture_stderr = true,
        })
        if not res or res.status ~= 0 or not res.stdout or res.stdout == "" then
            msg.warn("yucha_stream: wget failed status=" .. tostring(res and res.status) .. " falling back to ytdl_hook")
            return nil
        end
    end
    local data = utils.parse_json(res.stdout)
    if type(data) ~= "table" then
        msg.warn("yucha_stream: invalid JSON from /resolve, falling back to ytdl_hook")
        return nil
    end
    return data
end

local chapters_pending = nil

mp.add_hook("on_load", 5, function()
    chapters_pending = nil
    local url = mp.get_property("stream-open-filename", "")
    if not is_youtube(url) then
        return
    end
    local data = fetch_resolved(url)
    if not data then
        return
    end
    if data.abort then
        msg.error(data.error or "YouTube load failed")
        mp.set_property("stream-open-filename", "memory://")
        return
    end
    if not data.edl or data.edl == "" then
        msg.warn("yucha_stream: empty EDL payload, falling back to ytdl_hook")
        return
    end

    msg.info("yucha_stream: using pre-resolved stream via stream_proxy")
    mp.set_property("stream-open-filename", data.edl)
    if data.title and data.title ~= "" and mp.get_property("force-media-title", "") == "" then
        mp.set_property("file-local-options/force-media-title", data.title)
    end
    if type(data.subtitles) == "table" then
        for _, sub in ipairs(data.subtitles) do
            if sub.edl and sub.edl ~= "" then
                mp.commandv("sub-add", sub.edl, "auto", sub.title or "", sub.lang or "-")
            end
        end
    end
    if type(data.chapters) == "table" and #data.chapters > 0 then
        chapters_pending = data.chapters
    end
end)

mp.add_hook("on_preloaded", 10, function()
    if chapters_pending ~= nil then
        mp.set_property_native("chapter-list", chapters_pending)
        chapters_pending = nil
    end
end)

mp.set_property_native("user-data/yucha/hook-ready", true)
msg.info("yucha_stream: ready port=" .. tostring(resolve_port()))
