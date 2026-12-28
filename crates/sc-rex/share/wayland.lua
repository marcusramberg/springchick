-- The offer to open an app again is a link. termxy tells springchick when it
-- is pressed (`sc_rex::term_sock::REOPEN`).
local REOPEN = "springchick:reopen"

local function held_by(self, client)
  self.cache.by = client
  self:emit("shown", { now = client ~= nil })
  self:redraw()
end

-- Each of `lines`, wrapped, in the middle of the frame.
local function centred(frame, lines)
  local rows = {}
  for _, line in ipairs(lines) do
    for _, text in ipairs(rex.text.wrap(line.text, math.max(frame.width - 4, 10))) do
      rows[#rows + 1] = { text = text, style = line.style }
    end
    rows[#rows + 1] = { text = "" }
  end
  local top = math.floor((frame.height - #rows + 1) / 2)
  for at, row in ipairs(rows) do
    local left = math.floor((frame.width - rex.text.width(row.text)) / 2)
    frame:print(math.max(left, 0) + 1, math.max(top, 0) + at, row.style and row.style(row.text) or row.text)
  end
end

rex.block_type {
  name = "org.fjordxy.wayland.window",
  title = "Wayland window",
  description = "A window of an app on a springchick desktop. Closing the block closes the window.",
  -- Nothing here is `required`, and no other name is refused: the server
  -- does not bring back a block whose options no longer fit.
  options = {
    type = "object",
    properties = {
      app = { type = "string", description = "The app's desktop-entry id." },
      name = { type = "string", description = "The app's name, if it has a desktop entry to open it from." },
      host = { type = "string", description = "The machine the window is on." },
    },
  },
  events = {
    shown = {
      type = "object",
      properties = { now = { type = "boolean", description = "Whether a desktop has the window." } },
    },
  },
  methods = {
    about = {
      description = "Which app the window is of, and whether a desktop has it.",
      run = function(self)
        local of = self.options
        return { app = of.app, name = of.name, host = of.host, shown = self.cache.by ~= nil }
      end,
    },
    show = {
      description = "Says that the caller has the window, for as long as it is connected.",
      run = function(self, _, ctx)
        held_by(self, ctx.client_id)
        return { shown = true }
      end,
    },
  },
  on = {
    client_connection_changed = function(self, client)
      if client.client_id == self.cache.by and client.connection_state == "lost" then held_by(self, nil) end
    end,
    client_disconnected = function(self, client)
      if client.client_id == self.cache.by then held_by(self, nil) end
    end,
  },
  -- Also run when the server or the plugin starts again, and the desktop that
  -- has the window has to say so anew.
  create = function(self)
    self:set_title(self.options.name or self.options.app or "Window")
    held_by(self, nil)
  end,
  draw = function(self, frame)
    local app = self.options.name or self.options.app or "An app"
    local host = self.options.host or "another machine"
    if self.cache.by then return centred(frame, { { text = app .. " window on " .. host } }) end
    local lines = { { text = app .. " was here, on " .. host } }
    if self.options.name then
      local text = "On " .. host .. ", press Enter or here to open it again."
      lines[2] = { text = text, style = rex.tui.style { link = REOPEN, underline = true } }
    end
    centred(frame, lines)
  end,
}
