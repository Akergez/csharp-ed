using System.Text;
using System.Text.Json.Nodes;
using Zed.SolutionService.JsonRpc;
using Zed.SolutionService.Protocol;

namespace Zed.SolutionService.Tests;

public sealed class JsonRpcProtocolTests
{
    [Fact]
    public async Task HandshakeReturnsProtocolAndBackendVersion()
    {
        await using var harness = new JsonRpcTestHarness();
        await harness.SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = 1,
            ["method"] = "handshake",
            ["params"] = new JsonObject { ["protocolVersion"] = JsonRpcServer.ProtocolVersion },
        });

        var response = await harness.ReadAsync();
        Assert.Equal(1, response["id"]!.GetValue<int>());
        Assert.Equal(JsonRpcServer.ProtocolVersion, response["result"]!["protocolVersion"]!.GetValue<int>());
        Assert.Equal("test-backend", response["result"]!["backendVersion"]!.GetValue<string>());
    }

    [Fact]
    public async Task IncompatibleProtocolVersionIsRejected()
    {
        await using var harness = new JsonRpcTestHarness();
        await harness.SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = 1,
            ["method"] = "handshake",
            ["params"] = new JsonObject { ["protocolVersion"] = 999 },
        });

        var response = await harness.ReadAsync();
        Assert.Equal(ErrorCodes.IncompatibleProtocol, response["error"]!["code"]!.GetValue<int>());
        Assert.Equal(
            JsonRpcServer.ProtocolVersion,
            response["error"]!["data"]!["protocolVersion"]!.GetValue<int>());
        Assert.Equal("test-backend", response["error"]!["data"]!["backendVersion"]!.GetValue<string>());
    }

    [Fact]
    public async Task RequestsBeforeHandshakeAreRejected()
    {
        await using var harness = new JsonRpcTestHarness();
        await harness.SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = 1,
            ["method"] = "anything",
        });

        var response = await harness.ReadAsync();
        Assert.Equal(ErrorCodes.NotInitialized, response["error"]!["code"]!.GetValue<int>());
    }

    [Fact]
    public async Task MalformedJsonReturnsParseError()
    {
        await using var harness = new JsonRpcTestHarness();
        await harness.SendRawAsync("{ this is not json");

        var response = await harness.ReadAsync();
        Assert.True(response["id"] is null);
        Assert.Equal(ErrorCodes.ParseError, response["error"]!["code"]!.GetValue<int>());
    }

    [Fact]
    public async Task InvalidUtf8ReturnsParseError()
    {
        var bytes = new byte[] { (byte)'{', 0xFF, (byte)'}', (byte)'\n' };
        await using var stream = new MemoryStream(bytes);
        var lines = LineFraming.ReadLinesAsync(stream, 1024);
        await Assert.ThrowsAsync<RpcException>(async () =>
        {
            await foreach (var _ in lines)
            {
            }
        });
    }

    [Fact]
    public async Task OversizedMessageIsRejected()
    {
        await using var harness = new JsonRpcTestHarness(
            options: new JsonRpcServerOptions
            {
                MaxMessageBytes = 128,
                BackendVersion = "test-backend",
            });
        await harness.SendRawAsync(new string('x', 512));

        var response = await harness.ReadAsync();
        Assert.Equal(ErrorCodes.MessageTooLarge, response["error"]!["code"]!.GetValue<int>());
    }

    [Fact]
    public async Task UnknownMethodIsRejected()
    {
        await using var harness = new JsonRpcTestHarness();
        await harness.HandshakeAsync();
        await harness.SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = 2,
            ["method"] = "notARealMethod",
        });

        var response = await harness.ReadAsync();
        Assert.Equal(ErrorCodes.MethodNotFound, response["error"]!["code"]!.GetValue<int>());
    }

    [Fact]
    public async Task UnicodeRoundTripsThroughFraming()
    {
        const string value = "строка с переводом\nстроки и emoji 😀 \u0001";
        await using var harness = new JsonRpcTestHarness(server =>
        {
            server.Register("echo", (parameters, _) =>
            {
                var text = parameters.GetProperty("text").GetString()!;
                return Task.FromResult<JsonNode?>(new JsonObject { ["text"] = text });
            });
        });
        await harness.HandshakeAsync();
        await harness.SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = 3,
            ["method"] = "echo",
            ["params"] = new JsonObject { ["text"] = value },
        });

        var response = await harness.ReadAsync();
        Assert.Equal(value, response["result"]!["text"]!.GetValue<string>());
    }

    [Fact]
    public async Task LargeResponsesAreFramedIntact()
    {
        var payload = new string('ж', 200_000);
        await using var harness = new JsonRpcTestHarness(server =>
        {
            server.Register("large", (_, _) =>
                Task.FromResult<JsonNode?>(new JsonObject { ["text"] = payload }));
        });
        await harness.HandshakeAsync();
        await harness.SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = 4,
            ["method"] = "large",
        });

        var response = await harness.ReadAsync();
        Assert.Equal(payload.Length, response["result"]!["text"]!.GetValue<string>().Length);
    }

    [Fact]
    public async Task CancellationIsReported()
    {
        await using var harness = new JsonRpcTestHarness(server =>
        {
            server.Register("slow", async (_, cancellationToken) =>
            {
                await Task.Delay(TimeSpan.FromSeconds(30), cancellationToken);
                return null;
            });
        });
        await harness.HandshakeAsync();
        await harness.SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = 5,
            ["method"] = "slow",
        });
        await harness.SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["method"] = "$/cancelRequest",
            ["params"] = new JsonObject { ["id"] = 5 },
        });

        var response = await harness.ReadAsync();
        Assert.Equal(5, response["id"]!.GetValue<int>());
        Assert.Equal(ErrorCodes.RequestCancelled, response["error"]!["code"]!.GetValue<int>());
    }

    [Fact]
    public async Task TimeoutsAreReported()
    {
        await using var harness = new JsonRpcTestHarness(server =>
        {
            server.Register("slow", async (_, cancellationToken) =>
            {
                await Task.Delay(TimeSpan.FromSeconds(30), cancellationToken);
                return null;
            });
        });
        await harness.HandshakeAsync();
        await harness.SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = 6,
            ["method"] = "slow",
            ["params"] = new JsonObject { ["timeoutMs"] = 50 },
        });

        var response = await harness.ReadAsync();
        Assert.Equal(ErrorCodes.RequestTimeout, response["error"]!["code"]!.GetValue<int>());
    }

    [Fact]
    public async Task InternalErrorsAreSanitized()
    {
        await using var harness = new JsonRpcTestHarness(server =>
        {
            server.Register("fail", (_, _) =>
                throw new InvalidOperationException("secret internal detail"));
        });
        await harness.HandshakeAsync();
        await harness.SendAsync(new JsonObject
        {
            ["jsonrpc"] = "2.0",
            ["id"] = 7,
            ["method"] = "fail",
        });

        var raw = await harness.ReadAsync();
        Assert.Equal(ErrorCodes.InternalError, raw["error"]!["code"]!.GetValue<int>());
        Assert.Equal("Internal backend error.", raw["error"]!["message"]!.GetValue<string>());
        Assert.DoesNotContain("secret", raw.ToJsonString(), StringComparison.Ordinal);
    }

    [Fact]
    public async Task FramingSplitsOnLfAndStripsCr()
    {
        var bytes = Encoding.UTF8.GetBytes("{\"a\":1}\r\n{\"b\":2}\n");
        await using var stream = new MemoryStream(bytes);
        var lines = new List<string>();
        await foreach (var line in LineFraming.ReadLinesAsync(stream, 1024))
        {
            lines.Add(line);
        }

        Assert.Equal(["{\"a\":1}", "{\"b\":2}"], lines);
    }
}
