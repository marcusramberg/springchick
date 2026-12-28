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
      host = { type = "string", description = "The machine the window is on." },
      desktop = { type = "string", description = "The run of springchick that shows it." },
    },
  },
  methods = {
    about = {
      description = "The options the block was made with.",
      run = function(self) return self.options end,
    },
  },
  draw = function(self, frame)
    local dim = rex.tui.style { dim = true }
    local app, host = self.options.app or "A window", self.options.host or "another machine"
    frame:print(2, 1, app)
    frame:print(2, 2, dim("Its window is on " .. host .. "."))
    frame:print(2, 3, dim("Closing this closes it there."))
  end,
}
