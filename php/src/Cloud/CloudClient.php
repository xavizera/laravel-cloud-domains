<?php

namespace Xavizera\CloudDomains\Cloud;

use Illuminate\Http\Client\ConnectionException;
use Illuminate\Http\Client\Factory;
use Illuminate\Http\Client\PendingRequest;
use Illuminate\Http\Client\Response;
use Xavizera\CloudDomains\DomainOptions;
use Xavizera\CloudDomains\Enums\Cloudflare;
use Xavizera\CloudDomains\Enums\OperatorError;
use Xavizera\CloudDomains\Exceptions\MissingConfiguration;

/**
 * The Laravel Cloud requests this package needs.
 *
 * Responses are reduced to a Result, so bodies and tokens never reach logs or exceptions.
 *
 * @internal
 */
class CloudClient
{
    private const URL = 'https://cloud.laravel.com/api';

    private const MAX_PAGES = 100;

    public function __construct(
        private readonly Factory $http,
        private readonly ?string $token,
    ) {}

    public function create(string $environment, string $hostname, DomainOptions $options, string $idempotencyKey): Result
    {
        return $this->send(
            'create',
            fn (PendingRequest $request) => $request
                ->withHeader('Idempotency-Key', $idempotencyKey)
                ->post($this->path('environments', $environment, 'domains'), [
                    'name' => $hostname,
                    'www_redirect' => $options->wwwRedirect?->value,
                    'wildcard_enabled' => $options->wildcard,
                    'allow_downtime' => ! $options->zeroDowntime,
                    'cloudflare_strategy' => match ($options->cloudflare) {
                        Cloudflare::None => 'none',
                        Cloudflare::Dns => 'dns',
                        Cloudflare::Proxy => 'dns_proxy',
                    },
                    'verification_method' => $options->zeroDowntime ? 'pre_verification' : 'real_time',
                ]),
        );
    }

    /**
     * List every domain in the environment, including those this package didn't create.
     */
    public function list(string $environment): Result
    {
        $domains = [];

        for ($page = 1; $page <= self::MAX_PAGES; $page++) {
            $more = false;

            $result = $this->send(
                'list',
                fn (PendingRequest $request) => $request->get($this->path('environments', $environment, 'domains'), ['page' => $page]),
                function (Response $response) use (&$more) {
                    $more = filled($response->json('links.next'));
                },
            );

            if (! $result->ok()) {
                return $result;
            }

            array_push($domains, ...$result->domains);

            if (! $more) {
                return new Result(Action::Ok, $domains);
            }
        }

        // An incomplete list could make a domain look deleted.
        return new Result(Action::Operator, error: OperatorError::PaginationLimitExceeded);
    }

    public function get(string $id): Result
    {
        return $this->send('get', fn (PendingRequest $request) => $request->get($this->path('domains', $id)));
    }

    public function verify(string $id): Result
    {
        return $this->send('verify', fn (PendingRequest $request) => $request->post($this->path('domains', $id, 'verify')));
    }

    public function delete(string $id): Result
    {
        return $this->send('delete', fn (PendingRequest $request) => $request->delete($this->path('domains', $id)));
    }

    /**
     * Decide what to do with a failed request. A null status means that no response arrived.
     */
    public static function actionFor(string $operation, ?int $status, ?string $code = null, bool $nameRejected = false): Action
    {
        $serverProblem = $status === null || $status === 429 || $status >= 500;

        if ($status === 401 || $status === 403) {
            return Action::Operator;
        }

        if ($operation === 'verify') {
            return Action::Ignore;
        }

        return match (true) {
            $serverProblem => Action::Retry,
            $status === 404 && in_array($operation, ['get', 'delete'], true) => Action::ConfirmMissing,
            $status === 409 && $code === 'idempotency_key_response_unavailable' => Action::Find,
            $status === 409 => Action::Retry,
            $status === 422 && $operation === 'create' && $nameRejected && $code === null => Action::RetryLimited,
            default => Action::Operator,
        };
    }

    /**
     * @param  callable(PendingRequest): Response  $callback
     * @param  (callable(Response): void)|null  $inspect
     */
    private function send(string $operation, callable $callback, ?callable $inspect = null): Result
    {
        if (blank($this->token)) {
            throw MissingConfiguration::token();
        }

        try {
            $response = $callback(
                $this->http->baseUrl(self::URL)
                    ->withToken($this->token)
                    ->acceptJson()
                    ->asJson()
                    ->withoutRedirecting()
                    ->connectTimeout(5)
                    ->timeout(20)
            );
        } catch (ConnectionException) {
            return new Result(self::actionFor($operation, null));
        }

        if (! $response->successful()) {
            return $this->failure($operation, $response);
        }

        if ($operation === 'delete') {
            return new Result(Action::Ok);
        }

        $data = $response->json('data');
        $resources = $operation === 'list' ? $data : [$data];
        $domains = [];

        // Without a readable body we can't know what happened, so ask again.
        if (! is_array($resources)) {
            return new Result(Action::Retry);
        }

        foreach ($resources as $resource) {
            $domain = is_array($resource) ? CloudDomain::fromResource($resource) : null;

            if ($domain === null) {
                return new Result(Action::Retry);
            }

            $domains[] = $domain;
        }

        if ($inspect !== null) {
            $inspect($response);
        }

        return new Result(Action::Ok, $domains);
    }

    private function failure(string $operation, Response $response): Result
    {
        $code = $response->json('code');
        $retryAfter = $response->header('Retry-After');

        $action = self::actionFor(
            $operation,
            $response->status(),
            is_string($code) ? $code : null,
            filled($response->json('errors.name')),
        );

        return new Result(
            $action,
            error: $action === Action::Operator ? match ($response->status()) {
                401, 403 => OperatorError::Unauthorized,
                404 => OperatorError::EnvironmentUnavailable,
                default => OperatorError::RequestRejected,
            } : null,
            retryAfter: ctype_digit($retryAfter) ? (int) $retryAfter : null,
        );
    }

    private function path(string ...$segments): string
    {
        return '/'.implode('/', array_map(rawurlencode(...), $segments));
    }
}
