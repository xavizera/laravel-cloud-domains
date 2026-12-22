<?php

namespace Xavizera\CloudDomains\Tests\Fixtures;

use Illuminate\Database\Eloquent\Model;
use Xavizera\CloudDomains\HasCustomDomains;

class Team extends Model
{
    use HasCustomDomains;

    public $timestamps = false;

    protected $guarded = [];
}
