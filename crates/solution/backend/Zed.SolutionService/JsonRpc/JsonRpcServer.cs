using System.Collections.Concurrent;
using System.Reflection;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;

using Zed.SolutionService.Protocol;

namespace Zed.SolutionService.JsonRpc;

public sealed record JsonRpcServerOptions
{
    public int MaxMessageBytes { get; init; } = LineFraming.DefaultMaxMessageBytes;

    public TimeSpan DefaultRequestTimeout { get; init; } = TimeSpan.FromMinutes(10);

    public string? BackendVersion { get; init; }
}

public delegate Task<JsonNode?> JsonRpcHandler(JsonElement parameters, CancellationToken cancellationToken);

/// <summary>
/// Minimal JSON-RPC 2.0 server over newline-delimited JSON. The method set is
/// closed: only handlers registered through <see cref="Register"/> are callable,
/// which keeps the process from becoming a generic command executor.
/// </summary>
public sealed class JsonRpcServer
{
    public const int ProtocolVersion = 1;

    public const string HandshakeMethod = "handshake";

    private static readonly JsonSerializerOptions SerializerOptions = new()
    {
        Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
        WriteIndented = false,
    };

    private readonly Stream _input;
    private readonly Stream _output;
    private readonly JsonRpcServerOptions _options;
    private readonly Dictionary<string, JsonRpcHandler> _handlers = new(StringComparer.Ordinal);
    private readonly ConcurrentDictionary<string, RequestState> _inFlight = new(StringComparer.Ordinal);
    private readonly SemaphoreSlim _writeLock = new(1, 1);
    private readonly string _backendVersion;
    private bool _initialized;

    public JsonRpcServer(Stream input, Stream output, JsonRpcServerOptions? options = null)
    {
        _input = input;
        _output = output;
        _options = options ?? new JsonRpcServerOptions();
        _backendVersion = _options.BackendVersion ?? ResolveBackendVersion();
        Register(HandshakeMethod, HandleHandshakeAsync);
    }

    public static string ResolveBackendVersion()
    {
        var assembly = Assembly.GetExecutingAssembly();
        return assembly.GetCustomAttribute<AssemblyInformationalVersionAttribute>()?.InformationalVersion
            ?? assembly.GetName().Version?.ToString()
            ?? "0.0.0";
    }

    public void Register(string method, JsonRpcHandler handler)
    {
        ArgumentException.ThrowIfNullOrEmpty(method);
        ArgumentNullException.ThrowIfNull(handler);
        _handlers[method] = handler;
    }

    public async Task RunAsync(CancellationToken cancellationToken = default)
    {
        var pending = new List<Task>();
        try
        {
            await foreach (var line in LineFraming
                .ReadLinesAsync(_input, _options.MaxMessageBytes, cancellationToken)
                .ConfigureAwait(false))
            {
                if (string.IsNullOrWhiteSpace(line))
                {
                    continue;
                }

                var task = ProcessLineAsync(line, cancellationToken);
                pending.Add(task);
                // Completed tasks would otherwise accumulate for long sessions.
                pending.RemoveAll(static task => task.IsCompleted);
            }
        }
        catch (MessageTooLargeException)
        {
            await WriteErrorAsync(null, ErrorCodes.MessageTooLarge, "Incoming message exceeded the size limit.")
                .ConfigureAwait(false);
        }
        catch (RpcException exception)
        {
            await WriteErrorAsync(null, exception.Code, exception.Message).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
        }
        finally
        {
            foreach (var state in _inFlight.Values)
            {
                state.Cancel();
            }

            try
            {
                await Task.WhenAll(pending).ConfigureAwait(false);
            }
            catch
            {
                // Individual failures are already reported as JSON-RPC errors.
            }
        }
    }

    private async Task ProcessLineAsync(string line, CancellationToken serverCancellation)
    {
        JsonDocument document;
        try
        {
            document = JsonDocument.Parse(line);
        }
        catch (JsonException)
        {
            await WriteErrorAsync(null, ErrorCodes.ParseError, "Message is not valid JSON.").ConfigureAwait(false);
            return;
        }

        using (document)
        {
            var root = document.RootElement;
            if (root.ValueKind != JsonValueKind.Object)
            {
                await WriteErrorAsync(null, ErrorCodes.InvalidRequest, "Expected a JSON-RPC object.")
                    .ConfigureAwait(false);
                return;
            }

            if (!root.TryGetProperty("method", out var methodElement)
                || methodElement.ValueKind != JsonValueKind.String)
            {
                await WriteErrorAsync(
                        TryGetId(root, out var invalidId) ? invalidId : null,
                        ErrorCodes.InvalidRequest,
                        "Request is missing a method.")
                    .ConfigureAwait(false);
                return;
            }

            var method = methodElement.GetString()!;
            bool hasId = TryGetId(root, out var id);
            if (!hasId)
            {
                await HandleNotificationAsync(method, root).ConfigureAwait(false);
                return;
            }

            if (!root.TryGetProperty("id", out _))
            {
                return;
            }

            var requestId = id!.Value;
            if (!_initialized && method != HandshakeMethod)
            {
                await WriteErrorAsync(requestId, ErrorCodes.NotInitialized, "Handshake has not completed.")
                    .ConfigureAwait(false);
                return;
            }

            if (!_handlers.TryGetValue(method, out var handler))
            {
                await WriteErrorAsync(requestId, ErrorCodes.MethodNotFound, $"Unknown method '{method}'.")
                    .ConfigureAwait(false);
                return;
            }

            JsonElement parameters = root.TryGetProperty("params", out var paramsElement)
                ? paramsElement.Clone()
                : default;

            var key = RequestKey(requestId);
            var state = new RequestState(serverCancellation);
            _inFlight[key] = state;
            var timeout = TimeoutFromParameters(parameters) ?? _options.DefaultRequestTimeout;
            state.TimeoutAfter(timeout);

            try
            {
                var result = await handler(parameters, state.Token).WaitAsync(state.Token).ConfigureAwait(false);
                await WriteResultAsync(requestId, result).ConfigureAwait(false);
            }
            catch (OperationCanceledException) when (state.TimedOut)
            {
                await WriteErrorAsync(requestId, ErrorCodes.RequestTimeout, "The request timed out.")
                    .ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                await WriteErrorAsync(requestId, ErrorCodes.RequestCancelled, "The request was cancelled.")
                    .ConfigureAwait(false);
            }
            catch (RpcException exception)
            {
                await WriteErrorAsync(requestId, exception.Code, exception.Message, exception.Data)
                    .ConfigureAwait(false);
            }
            catch (Exception exception)
            {
                // Deliberately do not forward exception details to the client.
                Console.Error.WriteLine($"Unhandled backend error in '{method}': {exception.GetType().Name}");
                await WriteErrorAsync(requestId, ErrorCodes.InternalError, "Internal backend error.")
                    .ConfigureAwait(false);
            }
            finally
            {
                _inFlight.TryRemove(key, out _);
                state.Dispose();
            }
        }
    }

    private async Task HandleNotificationAsync(string method, JsonElement root)
    {
        if (method == "$/cancelRequest"
            && root.TryGetProperty("params", out var parameters)
            && TryGetId(parameters, out var id))
        {
            if (_inFlight.TryGetValue(RequestKey(id!.Value), out var state))
            {
                state.Cancel();
            }

            return;
        }
    }

    private Task<JsonNode?> HandleHandshakeAsync(JsonElement parameters, CancellationToken cancellationToken)
    {
        cancellationToken.ThrowIfCancellationRequested();
        if (!TryGetInt(parameters, "protocolVersion", out var protocolVersion))
        {
            throw RpcException.InvalidParams("Handshake requires an integer protocolVersion.");
        }

        if (protocolVersion != ProtocolVersion)
        {
            throw new RpcException(
                ErrorCodes.IncompatibleProtocol,
                "The backend supports a different protocol version.",
                new JsonObject
                {
                    ["protocolVersion"] = ProtocolVersion,
                    ["backendVersion"] = _backendVersion,
                });
        }

        _initialized = true;
        return Task.FromResult<JsonNode?>(new JsonObject
        {
            ["protocolVersion"] = ProtocolVersion,
            ["backendVersion"] = _backendVersion,
        });
    }

    private TimeSpan? TimeoutFromParameters(JsonElement parameters)
    {
        if (parameters.ValueKind != JsonValueKind.Object)
        {
            return null;
        }

        if (!parameters.TryGetProperty("timeoutMs", out var timeoutElement)
            || timeoutElement.ValueKind != JsonValueKind.Number
            || !timeoutElement.TryGetInt32(out var timeoutMs)
            || timeoutMs <= 0)
        {
            return null;
        }

        return TimeSpan.FromMilliseconds(timeoutMs);
    }

    private static bool TryGetId(JsonElement element, out JsonElement? id)
    {
        id = null;
        if (element.ValueKind != JsonValueKind.Object || !element.TryGetProperty("id", out var idElement))
        {
            return false;
        }

        if (idElement.ValueKind != JsonValueKind.String && idElement.ValueKind != JsonValueKind.Number)
        {
            return false;
        }

        id = idElement.Clone();
        return true;
    }

    private static bool TryGetInt(JsonElement element, string property, out int value)
    {
        value = 0;
        return element.ValueKind == JsonValueKind.Object
            && element.TryGetProperty(property, out var propertyElement)
            && propertyElement.ValueKind == JsonValueKind.Number
            && propertyElement.TryGetInt32(out value);
    }

    private static string RequestKey(JsonElement id) =>
        id.ValueKind == JsonValueKind.String ? $"s:{id.GetString()}" : $"n:{id.GetRawText()}";

    private Task WriteResultAsync(JsonElement id, JsonNode? result)
    {
        var response = new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = JsonNode.Parse(id.GetRawText()),
            ["result"] = result ?? new JsonObject(),
        };
        return WriteLineAsync(response);
    }

    private Task WriteErrorAsync(JsonElement? id, int code, string message, object? data = null)
    {
        var response = new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = id is { } idValue ? JsonNode.Parse(idValue.GetRawText()) : null,
            ["error"] = BuildError(code, message, data),
        };
        return WriteLineAsync(response);
    }

    private static JsonObject BuildError(int code, string message, object? data)
    {
        var error = new JsonObject
        {
            ["code"] = code,
            ["message"] = message,
        };

        if (data is JsonNode node)
        {
            error["data"] = node;
        }
        else if (data is not null)
        {
            error["data"] = JsonSerializer.SerializeToNode(data, SerializerOptions);
        }

        return error;
    }

    private async Task WriteLineAsync(JsonNode message)
    {
        var payload = message.ToJsonString(SerializerOptions);
        var bytes = System.Text.Encoding.UTF8.GetBytes(payload + "\n");
        await _writeLock.WaitAsync().ConfigureAwait(false);
        try
        {
            await _output.WriteAsync(bytes).ConfigureAwait(false);
            await _output.FlushAsync().ConfigureAwait(false);
        }
        finally
        {
            _writeLock.Release();
        }
    }

    private sealed class RequestState : IDisposable
    {
        private readonly CancellationTokenSource _clientCancellation;
        private readonly CancellationTokenSource _linked;
        private Timer? _timeoutTimer;

        public RequestState(CancellationToken serverCancellation)
        {
            _clientCancellation = new CancellationTokenSource();
            _linked = CancellationTokenSource.CreateLinkedTokenSource(
                serverCancellation,
                _clientCancellation.Token);
        }

        public CancellationToken Token => _linked.Token;

        public bool TimedOut { get; private set; }

        public void TimeoutAfter(TimeSpan timeout)
        {
            if (timeout <= TimeSpan.Zero || timeout == Timeout.InfiniteTimeSpan)
            {
                return;
            }

            _timeoutTimer = new Timer(
                static state =>
                {
                    var request = (RequestState)state!;
                    request.TimedOut = true;
                    request.Cancel();
                },
                this,
                timeout,
                Timeout.InfiniteTimeSpan);
        }

        public void Cancel() => _clientCancellation.Cancel();

        public void Dispose()
        {
            _timeoutTimer?.Dispose();
            _linked.Dispose();
            _clientCancellation.Dispose();
        }
    }
}
