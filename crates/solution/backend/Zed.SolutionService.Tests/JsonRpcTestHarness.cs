using System.IO.Pipelines;
using System.Text;
using System.Text.Json.Nodes;
using Zed.SolutionService.JsonRpc;
using Zed.SolutionService.Protocol;

namespace Zed.SolutionService.Tests;

/// <summary>
/// Connects a real <see cref="JsonRpcServer"/> to in-memory pipes so tests
/// exercise framing, dispatch, cancellation, and error mapping end to end.
/// </summary>
public sealed class JsonRpcTestHarness : IAsyncDisposable
{
    private readonly Pipe _input = new();
    private readonly Pipe _output = new();
    private readonly StreamWriter _clientInput;
    private readonly StreamReader _clientOutput;
    private readonly Task _serverTask;

    public JsonRpcTestHarness(Action<JsonRpcServer>? configure = null, JsonRpcServerOptions? options = null)
    {
        var server = new JsonRpcServer(
            _input.Reader.AsStream(),
            _output.Writer.AsStream(),
            options ?? new JsonRpcServerOptions
            {
                BackendVersion = "test-backend",
                DefaultRequestTimeout = TimeSpan.FromSeconds(30),
            });
        configure?.Invoke(server);
        _serverTask = Task.Run(() => server.RunAsync());
        _clientInput = new StreamWriter(_input.Writer.AsStream(), new UTF8Encoding(false))
        {
            AutoFlush = true,
        };
        _clientOutput = new StreamReader(_output.Reader.AsStream(), new UTF8Encoding(false));
    }

    public async Task HandshakeAsync(int protocolVersion = JsonRpcServer.ProtocolVersion)
    {
        await SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = 0,
            ["method"] = "handshake",
            ["params"] = new JsonObject { ["protocolVersion"] = protocolVersion },
        });

        var response = await ReadAsync();
        Assert.Equal(0, response["id"]!.GetValue<int>());
        Assert.NotNull(response["result"]);
    }

    public async Task SendAsync(JsonNode message)
    {
        await _clientInput.WriteLineAsync(message.ToJsonString());
    }

    public async Task SendRawAsync(string line)
    {
        await _clientInput.WriteLineAsync(line);
    }

    public async Task<JsonNode> ReadAsync()
    {
        var line = await _clientOutput.ReadLineAsync();
        Assert.NotNull(line);
        var node = JsonNode.Parse(line);
        Assert.NotNull(node);
        return node;
    }

    public async ValueTask DisposeAsync()
    {
        _clientInput.Dispose();
        await _input.Writer.CompleteAsync();
        _clientOutput.Dispose();
        try
        {
            await _serverTask.WaitAsync(TimeSpan.FromSeconds(10));
        }
        catch (TimeoutException)
        {
            Assert.Fail("The JSON-RPC server did not stop.");
        }
    }
}
