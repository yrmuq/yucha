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

local function read_resolved(url)
    local raw = mp.get_property_native("user-data/yucha/resolved")
    local data = nil
    if type(raw) == "table" then
        data = raw
    elseif type(raw) == "string" and raw ~= "" then
        data = utils.parse_json(raw)
    end
    if type(data) == "table" and data.url == url then
        mp.del_property("user-data/yucha/resolved")
        msg.info("yucha_stream: resolved cache hit")
        return data
    end
    return nil
end

local chapters_pending = nil

local function apply_resolved(data)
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
end

local resolve_seq = 0
local pending_hook = nil
local pending_url = nil
local pending_seq = nil
local pending_timer = nil

local function finish_pending(apply)
    local hook = pending_hook
    local url = pending_url
    pending_hook = nil
    pending_url = nil
    pending_seq = nil
    if pending_timer then
        pending_timer:kill()
        pending_timer = nil
    end
    if apply and url then
        local data = read_resolved(url)
        if data then
            apply_resolved(data)
        else
            msg.warn("yucha_stream: resolver returned no data, falling back to ytdl_hook")
        end
    end
    if hook then
        hook:cont()
    end
end

mp.register_script_message("yucha-resolved", function(msg_seq)
    if not pending_hook then
        return
    end
    if msg_seq ~= nil and pending_seq ~= nil and tostring(msg_seq) ~= tostring(pending_seq) then
        return
    end
    finish_pending(true)
end)

mp.add_hook("on_load", 5, function(hook)
    chapters_pending = nil
    finish_pending(false)
    local url = mp.get_property("stream-open-filename", "")
    if not is_youtube(url) then
        return
    end
    local data = read_resolved(url)
    if data then
        apply_resolved(data)
        return
    end

    resolve_seq = resolve_seq + 1
    pending_hook = hook
    pending_url = url
    pending_seq = resolve_seq
    hook:defer()
    pending_timer = mp.add_timeout(45, function()
        msg.warn("yucha_stream: resolve timed out, falling back to ytdl_hook")
        finish_pending(false)
    end)
    msg.info("yucha_stream: requesting in-process resolve seq=" .. tostring(pending_seq))
    mp.set_property_native("user-data/yucha/need-resolve", tostring(pending_seq) .. " " .. url)
end)

mp.add_hook("on_preloaded", 10, function()
    if chapters_pending ~= nil then
        mp.set_property_native("chapter-list", chapters_pending)
        chapters_pending = nil
    end
end)

mp.set_property_native("user-data/yucha/hook-ready", true)
msg.info("yucha_stream: ready port=" .. tostring(opts.port or ""))
