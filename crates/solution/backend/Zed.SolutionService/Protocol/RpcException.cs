namespace Zed.SolutionService.Protocol;

/// <summary>
/// An error that is safe to send to the client. <see cref="Exception.Message"/> is
/// surfaced verbatim, so callers must only construct these with sanitized text.
/// </summary>
public sealed class RpcException : Exception
{
    public RpcException(int code, string message, object? data = null)
        : base(message)
    {
        Code = code;
        Data = data;
    }

    public int Code { get; }

    public new object? Data { get; }

    public static RpcException InvalidParams(string message) =>
        new(ErrorCodes.InvalidParams, message);

    public static RpcException NotFound(string message) =>
        new(ErrorCodes.NotFound, message);

    public static RpcException OperationRejected(string message) =>
        new(ErrorCodes.OperationRejected, message);
}
