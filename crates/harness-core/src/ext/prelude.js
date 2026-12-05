// Runs once per runtime, before any extension. Natives (__read, __write, __exec, __log) and the
// globals __config_json and __root are provided by Rust. Everything here is plain ES5-style JS.
(function () {
  var cfg = JSON.parse(__config_json);
  var EVENTS = ["before_turn", "event", "after_turn", "pre_tool", "transition"];
  var RESERVED = ["agent", "command", "human"];
  var NAME = /^[A-Za-z0-9_-]+$/;
  var tools = [], commands = [], steps = [], statuses = [], handlers = {};
  EVENTS.forEach(function (e) { handlers[e] = []; });

  function msg(e) { return e && e.message ? String(e.message) : String(e); }
  function fn(f, what) { if (typeof f !== "function") throw new Error(what + " must be a function"); return f; }
  function settle(r) {
    if (r && typeof r.then === "function") throw new Error("async handlers are not supported");
    return r;
  }
  function text(r) {
    r = settle(r);
    return typeof r === "string" ? r : r === undefined ? "" : JSON.stringify(r);
  }
  function name(d, what, list, key) {
    if (!d || typeof d !== "object") throw new Error(what + " needs an object");
    var n = d[key];
    if (typeof n !== "string" || !NAME.test(n)) throw new Error(what + " " + key + " must match [A-Za-z0-9_-]+");
    for (var i = 0; i < list.length; i++)
      if (list[i][key] === n) throw new Error(what + " " + n + " is already registered by " + list[i].ext);
    return n;
  }
  function host(ext) {
    return {
      read: function (p) { return __read(String(p)); },
      write: function (p, t) { __write(String(p), String(t)); },
      exec: function (cmd, args, opts) {
        return JSON.parse(__exec(String(cmd), JSON.stringify(args || []), JSON.stringify(opts || {})));
      },
      log: function (m) { __log(ext, String(m)); },
      config: cfg,
      workspace: __root
    };
  }

  globalThis.__begin = function (ext) {
    var ctx = host(ext);
    var h = Object.assign({}, ctx);
    h.tool = function (d) {
      var n = name(d, "tool", tools, "name");
      fn(d.run, "tool run");
      tools.push({ name: n, description: String(d.description || ""),
        schema: d.schema || { type: "object" }, run: d.run, ext: ext, ctx: ctx });
    };
    h.command = function (d) {
      var n = name(d, "command", commands, "name");
      fn(d.run, "command run");
      commands.push({ name: n, description: String(d.description || ""), run: d.run, ext: ext, ctx: ctx });
    };
    h.step = function (d) {
      var k = name(d, "step", steps, "kind");
      if (RESERVED.indexOf(k) >= 0) throw new Error("step kind " + k + " is built in");
      fn(d.run, "step run");
      steps.push({ kind: k, run: d.run, ext: ext, ctx: ctx });
    };
    h.status = function (f) { statuses.push({ fn: fn(f, "status handler"), ext: ext, ctx: ctx }); };
    h.on = function (ev, f) {
      if (!handlers[ev]) throw new Error("unknown event " + ev + "; use one of " + EVENTS.join(", "));
      handlers[ev].push({ fn: fn(f, "handler"), ext: ext });
    };
    return h;
  };

  globalThis.__rollback = function (ext) {
    [tools, commands, steps, statuses].forEach(function (l) {
      for (var i = l.length - 1; i >= 0; i--) if (l[i].ext === ext) l.splice(i, 1);
    });
    EVENTS.forEach(function (e) {
      handlers[e] = handlers[e].filter(function (x) { return x.ext !== ext; });
    });
  };

  globalThis.__info = function () {
    var on = {};
    EVENTS.forEach(function (e) { on[e] = handlers[e].map(function (x) { return x.ext; }); });
    return JSON.stringify({
      tools: tools.map(function (t) { return { name: t.name, description: t.description, schema: t.schema, ext: t.ext }; }),
      commands: commands.map(function (c) { return { name: c.name, description: c.description, ext: c.ext }; }),
      steps: steps.map(function (s) { return { kind: s.kind, ext: s.ext }; }),
      status: statuses.map(function (s) { return s.ext; }),
      on: on
    });
  };

  function find(list, key, v) {
    for (var i = 0; i < list.length; i++) if (list[i][key] === v) return list[i];
    throw new Error("no " + key + " " + v);
  }

  globalThis.__call = function (kind, argJson) {
    var arg = JSON.parse(argJson), errors = [], out = null;
    globalThis.__at = "";
    function each(list, f) {
      list.forEach(function (x) {
        globalThis.__at = x.ext;
        try { f(x); } catch (e) { errors.push(x.ext + ": " + msg(e)); }
      });
    }
    switch (kind) {
      case "before_turn":
        each(handlers.before_turn, function (x) { settle(x.fn(arg)); });
        out = arg;
        break;
      case "event": case "after_turn":
        each(handlers[kind], function (x) { settle(x.fn(arg)); });
        break;
      case "transition":
        each(handlers.transition, function (x) { settle(x.fn(arg[0], arg[1], arg[2])); });
        break;
      case "pre_tool":
        out = { allow: true };
        for (var i = 0; i < handlers.pre_tool.length && out.allow; i++) {
          var x = handlers.pre_tool[i];
          globalThis.__at = x.ext;
          try {
            var r = settle(x.fn(arg));
            if (r === false) out = { allow: false, reason: "denied by " + x.ext };
            else if (r && r.allow === false) out = { allow: false, reason: String(r.reason || "denied by " + x.ext) };
          } catch (e) {
            out = { allow: false, reason: "pre_tool handler in " + x.ext + " failed: " + msg(e) };
          }
        }
        break;
      case "tool": { var t = find(tools, "name", arg.name); globalThis.__at = t.ext; out = text(t.run(arg.args || {}, t.ctx)); break; }
      case "command": { var c = find(commands, "name", arg.name); globalThis.__at = c.ext; out = text(c.run(arg.args || "", c.ctx)); break; }
      case "step": { var s = find(steps, "kind", arg.kind); globalThis.__at = s.ext; out = text(s.run(arg.task, s.ctx)); break; }
      case "status":
        out = [];
        each(statuses, function (x) {
          var v = settle(x.fn(x.ctx));
          if (v !== undefined && v !== null && String(v) !== "") out.push(String(v));
        });
        break;
      default: throw new Error("unknown call " + kind);
    }
    return JSON.stringify({ out: out, errors: errors });
  };
})();
