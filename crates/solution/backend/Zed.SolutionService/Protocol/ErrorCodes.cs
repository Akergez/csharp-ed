namespace Zed.SolutionService.Protocol;

/// <summary>
/// JSON-RPC error codes used by the backend. Only codes defined here are sent to
/// the client; unexpected exceptions are flattened into <see cref="InternalError"/>
/// so that implementation details never cross the process boundary.
/// </summary>
public static class ErrorCodes
{
    public const int ParseError = -32700;
    public const int InvalidRequest = -32600;
    public const int MethodNotFound = -32601;
    public const int InvalidParams = -32602;
    public const int InternalError = -32603;

    /// <summary>Handshake protocol version mismatch.</summary>
    public const int IncompatibleProtocol = -32000;

    /// <summary>The request exceeded its allotted time.</summary>
    public const int RequestTimeout = -32001;

    /// <summary>The request was cancelled by the client.</summary>
    public const int RequestCancelled = -32002;

    /// <summary>The incoming message exceeded the framing limit.</summary>
    public const int MessageTooLarge = -32003;

    /// <summary>The backend has not completed the handshake yet.</summary>
    public const int NotInitialized = -32004;

    /// <summary>A solution, project, or file could not be found.</summary>
    public const int NotFound = -32005;

    /// <summary>The operation failed an optimistic-concurrency or capability check.</summary>
    public const int OperationRejected = -32006;
}
