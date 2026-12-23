<?php

return [

    /*
    |--------------------------------------------------------------------------
    | Laravel Cloud
    |--------------------------------------------------------------------------
    |
    | The API token and the environment that serves your customers' domains.
    | Limit the token to this environment, and give it only the permissions
    | environment.view and environment_domain.create, .edit and .delete.
    |
    | On Laravel Cloud, the environment's ID is found by itself. Set
    | LARAVEL_CLOUD_ENVIRONMENT_ID only to use another environment.
    |
    */

    'token' => env('LARAVEL_CLOUD_API_TOKEN'),

    'environment' => filled(env('LARAVEL_CLOUD_ENVIRONMENT_ID'))
        ? env('LARAVEL_CLOUD_ENVIRONMENT_ID')
        : env('LARAVEL_CLOUD_ENV_UUID'),

    /*
    |--------------------------------------------------------------------------
    | Reserved Hostnames
    |--------------------------------------------------------------------------
    |
    | Hostnames that customers may not add. Use "*.example.com" to reserve
    | every subdomain. The host of APP_URL and every *.laravel.cloud host
    | are always reserved.
    |
    */

    'reserved' => [
        // 'example.com',
        // '*.example.com',
    ],

    /*
    |--------------------------------------------------------------------------
    | Database and Queue
    |--------------------------------------------------------------------------
    |
    | The connections to use, or null for your application's defaults. If each
    | tenant has its own database, set this to your central connection.
    |
    */

    'database' => env('CLOUD_DOMAINS_DB_CONNECTION'),

    'queue' => [
        'connection' => env('CLOUD_DOMAINS_QUEUE_CONNECTION'),
        'name' => env('CLOUD_DOMAINS_QUEUE'),
    ],

];
