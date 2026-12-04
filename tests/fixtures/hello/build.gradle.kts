plugins {
    base
}

tasks.register("hello") {
    group = "greeting"
    description = "Prints a greeting"
    doLast {
        println("hello from gradle-tui")
    }
}
