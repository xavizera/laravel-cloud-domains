<?php

namespace Xavizera\CloudDomains\Tests\Fixtures;

/**
 * A model whose keys look the same as a team's.
 */
class Account extends Team
{
    protected $table = 'teams';
}
