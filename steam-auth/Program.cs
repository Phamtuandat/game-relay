// Game Relay is unofficial. Authorized use only. No piracy or DRM circumvention. See DISCLAIMER.md.
using System.Globalization;
using System.Security.Cryptography;
using System.Text.Json;
using SteamKit2;
using SteamKit2.Authentication;
using SteamKit2.Internal;

// The parent owns a private pipe in each direction. Only protocol messages go to stdout.
using var reader = new StreamReader(Console.OpenStandardInput());
using var timeout = new CancellationTokenSource();
var cancellation = timeout.Token;
var client = new SteamClient(SteamConfiguration.Create(config => config
    .WithProtocolTypes(ProtocolTypes.WebSocket)
    .WithConnectionTimeout(TimeSpan.FromSeconds(12))));
var connected = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
var licenses = new TaskCompletionSource<SteamApps.LicenseListCallback>(TaskCreationOptions.RunContinuationsAsynchronously);
var loggedOn = new TaskCompletionSource<SteamUser.LoggedOnCallback>(TaskCreationOptions.RunContinuationsAsynchronously);
var manager = new CallbackManager(client);
using var onConnect = manager.Subscribe<SteamClient.ConnectedCallback>(_ => connected.TrySetResult());
using var onLicenses = manager.Subscribe<SteamApps.LicenseListCallback>(result => licenses.TrySetResult(result));
using var onLogon = manager.Subscribe<SteamUser.LoggedOnCallback>(result => loggedOn.TrySetResult(result));
using var onDisconnect = manager.Subscribe<SteamClient.DisconnectedCallback>(_ => timeout.Cancel());

var restoring = false;
try
{
    timeout.CancelAfter(TimeSpan.FromSeconds(15));
    var request = await ReadRequest(reader, cancellation);
    var login = request.Action is "qr" or "credentials";
    timeout.CancelAfter(login ? TimeSpan.FromMinutes(3)
        : request.Action == "sync" ? TimeSpan.FromSeconds(45) : TimeSpan.FromSeconds(90));
    // Once the initial request has been read, EOF cancels the session even when no Guard code is needed.
    var input = new GuardInput(reader, timeout, request.PreferCode);
    _ = input.ReadAsync();
    _ = PumpCallbacks(manager, cancellation);
    client.Connect();
    await connected.Task.WaitAsync(cancellation);
    if (login)
    {
        var details = new AuthSessionDetails
        {
            DeviceFriendlyName = "Game Relay",
            IsPersistentSession = true,
        };
        AuthSession session;
        if (request.Action == "qr")
        {
            var qr = await client.Authentication.BeginAuthSessionViaQRAsync(details).WaitAsync(cancellation);
            qr.ChallengeURLChanged = () => Output(new { kind = "qr", url = qr.ChallengeURL });
            Output(new { kind = "qr", url = qr.ChallengeURL });
            session = qr;
        }
        else
        {
            details.Authenticator = input;
            details.Username = request.AccountName;
            details.Password = request.Password;
            request.Password = null;
            session = await client.Authentication.BeginAuthSessionViaCredentialsAsync(details).WaitAsync(cancellation);
            details.Password = null;
        }

        var result = await session.PollingWaitForResultAsync(cancellation).WaitAsync(cancellation);
        var id = TokenSubject(result.RefreshToken);
        Output(new { kind = "authenticated", id, accountName = result.AccountName, refreshToken = result.RefreshToken });
    }
    else if (request.Action is "sync" or "inspect" or "download")
    {
        restoring = true;
        var token = request.RefreshToken ?? "";
        var id = request.Id ?? "";
        if (TokenSubject(token) != id || string.IsNullOrWhiteSpace(request.AccountName))
            throw new InvalidDataException();
        var steamId = ulong.Parse(id, CultureInfo.InvariantCulture);
        var user = client.GetHandler<SteamUser>()!;
        user.LogOn(new SteamUser.LogOnDetails
        {
            Username = request.AccountName,
            AccessToken = token,
            ShouldRememberPassword = true,
            MachineName = "Game Relay",
            LoginID = (uint)RandomNumberGenerator.GetInt32(1, int.MaxValue),
        });

        var logon = await loggedOn.Task.WaitAsync(cancellation);
        RequireSuccess(logon.Result);
        if (client.SteamID?.ConvertToUInt64() != steamId)
            throw new InvalidDataException();

        var renewed = await client.Authentication.GenerateAccessTokenForAppAsync(
            new SteamID(steamId), token, allowRenewal: true).WaitAsync(cancellation);
        if (!string.IsNullOrEmpty(renewed.RefreshToken))
        {
            if (TokenSubject(renewed.RefreshToken) != id)
                throw new InvalidDataException();
            Output(new { kind = "renewed", refreshToken = renewed.RefreshToken });
        }

        restoring = false;
        if (request.Action == "sync")
        {
            var player = client.GetHandler<SteamUnifiedMessages>()!.CreateService<Player>();
            var job = player.GetOwnedGames(new CPlayer_GetOwnedGames_Request
            {
                steamid = steamId,
                include_appinfo = true,
                include_played_free_games = true,
                include_free_sub = true,
            });
            var games = await job.ToTask().WaitAsync(cancellation);
            RequireSuccess(games.Result);
            if (!games.Body.ShouldSerializegame_count() && games.Body.games.Count == 0)
                throw new InvalidDataException();
            user.LogOff();
            Output(new
            {
                kind = "library",
                games = games.Body.games.Where(game => game.appid > 0).Select(game => new { game.appid, game.name }),
            });
        }
        else
        {
            using var transfer = new SteamContentDownload(client, cancellation);
            var plan = await transfer.Discover(request.AppId, await licenses.Task.WaitAsync(cancellation));
            Output(new { kind = "contentPlan", plan = transfer.Description(plan) });
            if (request.Action == "download")
            {
                timeout.CancelAfter(Timeout.InfiniteTimeSpan);
                var work = request.Work ?? throw new ContentFailure("UnsafePaths");
                var payload = await transfer.Download(plan, work, request.Previous,
                    (bytes, total) => Output(new { kind = "contentProgress", bytes, total }));
                Output(new { kind = "contentReady", payload });
            }
            user.LogOff();
        }

    }
    else
    {
        throw new InvalidDataException();
    }
}
catch (AuthenticationException exception)
{
    Output(new { kind = "error", code = exception.Result.ToString(), restoring });
    return 1;
}
catch (ContentFailure failure)
{
    Output(new { kind = "error", code = failure.Code });
    return 1;
}
catch (OperationCanceledException)
{
    Output(new { kind = "error", code = "Timeout" });
    return 1;
}
catch (NotImplementedException)
{
    Output(new { kind = "error", code = "UnsupportedGuard" });
    return 1;
}
catch (Exception)
{
    // Libraries can include request data in exception messages. Never forward exception text.
    Output(new { kind = "error", code = "RequestFailed" });
    return 1;
}
finally
{
    client.Disconnect();
    await timeout.CancelAsync();
}
return 0;

static void RequireSuccess(EResult result)
{
    if (result != EResult.OK)
        throw new AuthenticationException("Steam rejected the request", result);
}

static async Task<Request> ReadRequest(StreamReader reader, CancellationToken cancellation)
{
    var line = await reader.ReadLineAsync(cancellation);
    return JsonSerializer.Deserialize<Request>(line ?? "", new JsonSerializerOptions
    {
        PropertyNameCaseInsensitive = true,
    }) ?? throw new InvalidDataException();
}

static async Task PumpCallbacks(CallbackManager manager, CancellationToken cancellation)
{
    while (!cancellation.IsCancellationRequested)
        await manager.RunWaitCallbackAsync(cancellation);
}

static string TokenSubject(string token)
{
    var parts = token.Split('.');
    if (parts.Length != 3)
        throw new InvalidDataException();
    var segment = parts[1].Replace('-', '+').Replace('_', '/');
    segment = segment.PadRight((segment.Length + 3) / 4 * 4, '=');
    using var claims = JsonDocument.Parse(Convert.FromBase64String(segment));
    var id = claims.RootElement.GetProperty("sub").GetString() ?? "";
    if (!ulong.TryParse(id, NumberStyles.None, CultureInfo.InvariantCulture, out var number)
        || number <= 76561197960265728 || number > 76561202255233023)
        throw new InvalidDataException();
    return id;
}

static void Output<T>(T value) => Console.WriteLine(JsonSerializer.Serialize(value));

sealed class Request
{
    public string? Action { get; init; }
    public string? Id { get; init; }
    public string? AccountName { get; init; }
    public string? Password { get; set; }
    public string? RefreshToken { get; init; }
    public bool PreferCode { get; init; }
    public uint AppId { get; init; }
    public string? Work { get; init; }
    public string? Previous { get; init; }
}

sealed class GuardInput(StreamReader reader, CancellationTokenSource timeout, bool preferCode) : IAuthenticator
{
    private readonly System.Threading.Channels.Channel<string> codes =
        System.Threading.Channels.Channel.CreateBounded<string>(1);

    public async Task ReadAsync()
    {
        // Do not shut down or interact with other processes on cancellation.
        while (!timeout.IsCancellationRequested)
        {
            var line = await reader.ReadLineAsync(timeout.Token);
            if (line is null)
            {
                await timeout.CancelAsync();
                return;
            }
            if (line.Length is >= 4 and <= 10 && line.All(char.IsAsciiLetterOrDigit))
                codes.Writer.TryWrite(line);
        }
    }

    public Task<string> GetDeviceCodeAsync(bool previousCodeWasIncorrect) =>
        GetCodeAsync("deviceCode", previousCodeWasIncorrect);

    public Task<string> GetEmailCodeAsync(string email, bool previousCodeWasIncorrect) =>
        GetCodeAsync("emailCode", previousCodeWasIncorrect);

    public Task<bool> AcceptDeviceConfirmationAsync()
    {
        if (!preferCode)
            Console.WriteLine("{\"kind\":\"mobileConfirmation\"}");
        return Task.FromResult(!preferCode);
    }

    private async Task<string> GetCodeAsync(string kind, bool incorrect)
    {
        Console.WriteLine(JsonSerializer.Serialize(new { kind, incorrect }));
        return await codes.Reader.ReadAsync(timeout.Token);
    }
}
