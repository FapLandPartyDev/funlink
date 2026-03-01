// SPDX-License-Identifier: LGPL-3.0-or-later

using System.Text.Json;

namespace Funlink;

/// <summary>One funscript action.</summary>
/// <param name="At">Media time in milliseconds.</param>
/// <param name="Pos">Position from 0 to 100.</param>
public readonly record struct FunscriptAction(long At, double Pos);

/// <summary>
/// A script that the app generates while it runs, for example from game state. Push actions a little ahead of the
/// media time, about 100 to 250 ms. Pushes are sent every 50 ms: as <c>funscript_append</c> to players that support
/// it, and as the whole script, at most every 250 ms, to the others. Thread-safe.
/// </summary>
/// <remarks>
/// <see cref="OfsServer.SetScript"/>, <see cref="OfsServer.RemoveScript"/> or <see cref="OfsServer.ClearScripts"/>
/// on the same name end the live script; pushing to it afterwards throws <see cref="ObjectDisposedException"/>.
/// </remarks>
public sealed class LiveScript : IDisposable
{
    private const int FlushMs = 50;
    private const int FullMs = 250;
    private const int MaxPerAppend = 1000;

    private readonly OfsServer _server;
    private readonly int _maxActions;
    private readonly List<FunscriptAction> _kept = [];
    private readonly Timer _flushTimer;
    private readonly Timer _fullTimer;
    private List<FunscriptAction> _pending = [];
    private long? _last;
    private long _lastFull = long.MinValue / 2;
    private bool _flushScheduled;
    private bool _fullScheduled;
    private bool _ended;

    internal LiveScript(OfsServer server, string name, int maxActions)
    {
        _server = server;
        _maxActions = maxActions;
        Name = name;
        _flushTimer = new Timer(_ =>
        {
            lock (_server.Gate)
            {
                _flushScheduled = false;
                FlushLocked();
            }
        });
        _fullTimer = new Timer(_ =>
        {
            lock (_server.Gate)
            {
                _fullScheduled = false;
                if (!_ended) RequestFull();
            }
        });
    }

    /// <summary>The script's name.</summary>
    public string Name { get; }

    /// <summary>Whether the script was removed, replaced, or its server closed.</summary>
    public bool IsEnded
    {
        get
        {
            lock (_server.Gate) return _ended;
        }
    }

    /// <summary>The actions the server keeps, including ones not sent yet.</summary>
    public IReadOnlyList<FunscriptAction> Actions
    {
        get
        {
            lock (_server.Gate) return [.. _kept, .. _pending];
        }
    }

    /// <summary>Adds one action.</summary>
    /// <param name="atMs">Media time in milliseconds, later than the last action's.</param>
    /// <param name="pos">Position from 0 to 100.</param>
    /// <exception cref="ArgumentException">The time is not later than the last action's, or the position is outside 0 to 100.</exception>
    /// <exception cref="ObjectDisposedException">The script ended.</exception>
    public void Push(long atMs, double pos) => PushAll([new FunscriptAction(atMs, pos)]);

    /// <summary>Adds actions in time order. Either all of them are added or none.</summary>
    /// <exception cref="ArgumentException">A time is not later than the one before, or a position is outside 0 to 100.</exception>
    /// <exception cref="ObjectDisposedException">The script ended.</exception>
    public void PushAll(IEnumerable<FunscriptAction> actions)
    {
        ArgumentNullException.ThrowIfNull(actions);
        var list = actions.ToArray();
        foreach (var action in list)
        {
            if (!(action.Pos >= 0 && action.Pos <= 100)) throw new ArgumentOutOfRangeException(nameof(actions), "pos must be from 0 to 100");
        }
        lock (_server.Gate)
        {
            ObjectDisposedException.ThrowIf(_ended, this);
            long? last = _last;
            foreach (var action in list)
            {
                if (last is { } previous && action.At <= previous) throw new ArgumentException("each action must be later than the one before", nameof(actions));
                last = action.At;
            }
            if (list.Length == 0) return;
            _pending.AddRange(list);
            _last = last;
            if (_flushScheduled) return;
            _flushScheduled = true;
            _flushTimer.Change(FlushMs, Timeout.Infinite);
        }
    }

    /// <summary>Sends the pushed actions now instead of within 50 ms.</summary>
    public void Flush()
    {
        lock (_server.Gate) FlushLocked();
    }

    /// <summary>Drops all actions; players reset the script to empty. The next action may have any time.</summary>
    /// <exception cref="ObjectDisposedException">The script ended.</exception>
    public void Clear()
    {
        lock (_server.Gate)
        {
            ObjectDisposedException.ThrowIf(_ended, this);
            _kept.Clear();
            _pending.Clear();
            _last = null;
            _lastFull = Environment.TickCount64;
            _server.Broadcast(FullFrame());
        }
    }

    /// <summary>Sends <c>funscript_remove</c> and ends the script. Does nothing once it ended.</summary>
    public void Remove()
    {
        lock (_server.Gate)
        {
            if (!_ended) _server.RemoveScriptLocked(Name);
        }
    }

    /// <summary>Same as <see cref="Remove"/>.</summary>
    public void Dispose() => Remove();

    /// <summary>Stops the timers. Called under the server's gate.</summary>
    internal void End()
    {
        if (_ended) return;
        _ended = true;
        _pending.Clear();
        _flushTimer.Dispose();
        _fullTimer.Dispose();
    }

    /// <summary>
    /// The kept script as <c>funscript_change</c>, or its newest actions when the whole would exceed the 256 KiB
    /// message limit. Called under the server's gate.
    /// </summary>
    internal byte[] FullFrame()
    {
        var count = _kept.Count;
        while (true)
        {
            var frame = OfsServer.ScriptFrame(Name, w =>
            {
                w.WriteStartObject();
                w.WriteString("version", "1.0");
                w.WriteBoolean("inverted", false);
                w.WriteNumber("range", 100);
                WriteActions(w, _kept.Skip(_kept.Count - count));
                w.WriteEndObject();
            });
            // The frame header is at most 10 bytes; the limit is on the message.
            if (frame.Length <= OfsServer.MaxMessage || count == 0) return frame;
            count = Math.Min(count - 1, (int)(count * (OfsServer.MaxMessage * 0.98 / frame.Length)));
        }
    }

    private void FlushLocked()
    {
        if (_ended || _pending.Count == 0) return;
        var batch = _pending;
        _pending = [];
        _kept.AddRange(batch);
        if (_kept.Count > _maxActions) _kept.RemoveRange(0, _kept.Count - _maxActions);
        _server.SendTo(appending: true, () => batch.Chunk(MaxPerAppend).Select(AppendFrame).ToArray());
        if (!_server.HasPlayers(appending: false)) return;
        RequestFull();
    }

    /// <summary>Sends the whole script to players without appends now, or when the 250 ms window ends.</summary>
    private void RequestFull()
    {
        // A scheduled resend will carry the latest state; its timer may run late, so it alone decides.
        if (_fullScheduled) return;
        var wait = _lastFull + FullMs - Environment.TickCount64;
        if (wait <= 0)
        {
            _lastFull = Environment.TickCount64;
            _server.SendTo(appending: false, () => [FullFrame()]);
            return;
        }
        _fullScheduled = true;
        _fullTimer.Change(wait, Timeout.Infinite);
    }

    private byte[] AppendFrame(FunscriptAction[] actions) => OfsServer.Event("funscript_append", w =>
    {
        w.WriteStartObject();
        w.WriteString("name", Name);
        WriteActions(w, actions);
        w.WriteEndObject();
    });

    private static void WriteActions(Utf8JsonWriter w, IEnumerable<FunscriptAction> actions)
    {
        w.WriteStartArray("actions");
        foreach (var action in actions)
        {
            w.WriteStartObject();
            w.WriteNumber("at", action.At);
            w.WriteNumber("pos", action.Pos);
            w.WriteEndObject();
        }
        w.WriteEndArray();
    }
}
