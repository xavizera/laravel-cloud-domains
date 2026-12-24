<?php

namespace Xavizera\CloudDomains\Enums;

/**
 * Which way Laravel Cloud redirects between a hostname and its "www." name.
 */
enum WwwRedirect: string
{
    case RootToWww = 'root_to_www';
    case WwwToRoot = 'www_to_root';
}
